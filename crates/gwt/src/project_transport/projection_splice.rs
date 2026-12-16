//! Byte-exact splice encoding for already serialized projection events.

use std::{collections::HashMap, ops::Range, sync::Arc};

const MAGIC: &[u8; 4] = b"GWP\x01";
const HEADER_SIZE: usize = 25;
const MATCH_BLOCK: usize = 128 * 1024;
const ANCHOR_BYTES: usize = 48;
const LOCAL_BYTES: usize = 64 * 1024;
const LOCAL_ANCHORS: usize = 12;
const NEARBY_BYTES: usize = 512 * 1024;
const NEARBY_ANCHORS: usize = 256;
const MAX_REALIGNMENTS: usize = 128;

/// The two kinds prepared by the Active Work workers.
#[derive(Clone, Copy)]
pub enum PreparedActiveWorkKind {
    Full,
    Patch,
}

impl PreparedActiveWorkKind {
    pub(super) fn event_kind(self) -> &'static str {
        match self {
            Self::Full => "active_work_projection",
            Self::Patch => "active_work_projection_patch",
        }
    }
}

/// Optional browser capabilities. Both use the same splice envelope.
#[derive(Clone, Copy)]
pub enum ProjectionSpliceVersion {
    V1,
    V2,
}

impl ProjectionSpliceVersion {
    pub fn from_query(value: &str) -> Option<Self> {
        match value {
            "1" => Some(Self::V1),
            "2" => Some(Self::V2),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum ProjectionChannel {
    Full = 1,
    Patch = 2,
    Roster = 3,
}

/// Each serialized event kind owns an independent sequence and base. The
/// initial frame and any unprofitable splice are sent as the original text.
pub(super) struct ProjectionSplices {
    version: ProjectionSpliceVersion,
    bases: [Option<(u64, Arc<str>)>; 3],
}

impl ProjectionSplices {
    pub(super) fn new(version: ProjectionSpliceVersion) -> Self {
        Self {
            version,
            bases: [None, None, None],
        }
    }

    pub(super) fn channel(&self, kind: &str) -> Option<ProjectionChannel> {
        if kind == PreparedActiveWorkKind::Full.event_kind() {
            Some(ProjectionChannel::Full)
        } else if kind == PreparedActiveWorkKind::Patch.event_kind() {
            Some(ProjectionChannel::Patch)
        } else if kind == "agent_roster" && matches!(self.version, ProjectionSpliceVersion::V2) {
            Some(ProjectionChannel::Roster)
        } else {
            None
        }
    }

    pub(super) fn prepare(
        &self,
        channel: ProjectionChannel,
        payload: &str,
    ) -> Option<(u64, Option<Vec<u8>>)> {
        let Some((base_seq, base)) = &self.bases[channel as usize - 1] else {
            return Some((1, None));
        };
        let seq = base_seq.checked_add(1)?;
        Some((seq, encode(base, payload, channel, *base_seq, seq)))
    }

    pub(super) fn record_sent(&mut self, channel: ProjectionChannel, seq: u64, payload: Arc<str>) {
        self.bases[channel as usize - 1] = Some((seq, payload));
    }
}

#[derive(Debug)]
enum Span {
    Copy(Range<usize>),
    Literal(Range<usize>),
}

impl Span {
    fn wire_len(&self) -> usize {
        match self {
            Self::Copy(_) => 9,
            Self::Literal(range) => 5 + range.len(),
        }
    }
}

/// Encode a smaller frame referencing byte ranges of the preceding frame.
/// Sequence identities are scoped to one WebSocket and projection stream.
fn encode(
    base: &str,
    next: &str,
    channel: ProjectionChannel,
    base_seq: u64,
    seq: u64,
) -> Option<Vec<u8>> {
    let size = u32::try_from(next.len()).ok()?;
    if next.len() <= HEADER_SIZE || u32::try_from(base.len()).is_err() {
        return None;
    }

    let spans = find_spans(base, next);
    let wire_len = spans
        .iter()
        .try_fold(HEADER_SIZE, |len, span| len.checked_add(span.wire_len()))?;
    if wire_len >= next.len() {
        return None;
    }

    let mut wire = Vec::with_capacity(wire_len);
    wire.extend_from_slice(MAGIC);
    wire.push(channel as u8);
    wire.extend_from_slice(&base_seq.to_le_bytes());
    wire.extend_from_slice(&seq.to_le_bytes());
    wire.extend_from_slice(&size.to_le_bytes());
    for span in spans {
        match span {
            Span::Copy(range) => {
                wire.push(0);
                wire.extend_from_slice(&(range.start as u32).to_le_bytes());
                wire.extend_from_slice(&(range.len() as u32).to_le_bytes());
            }
            Span::Literal(range) => {
                wire.push(1);
                wire.extend_from_slice(&(range.len() as u32).to_le_bytes());
                wire.extend_from_slice(next.get(range)?.as_bytes());
            }
        }
    }
    Some(wire)
}

fn find_spans(base: &str, next: &str) -> Vec<Span> {
    let mut spans = Vec::with_capacity(12);
    let mut base_at = 0;
    let mut next_at = 0;
    let leading = shared_edge(base, next, false);
    let trailing = shared_edge(&base[leading..], &next[leading..], true);
    let base_end = base.len() - trailing;
    let next_end = next.len() - trailing;
    if leading > 0 {
        push_span(&mut spans, Span::Copy(0..leading));
        base_at = leading;
        next_at = leading;
    }

    // Each attempt probes only a fixed number of nearby boundaries. Larger
    // edits become literals, and an unprofitable frame stays plain text.
    for _ in 0..MAX_REALIGNMENTS {
        if next_at == next_end || base_at == base_end {
            break;
        }
        let base_tail = &base[..base_end];
        let next_tail = &next[..next_end];
        let Some((matched_base, matched_next)) =
            local_anchor(base_tail, next_tail, base_at, next_at)
                .or_else(|| nearby_anchor(base_tail, next_tail, base_at, next_at))
        else {
            break;
        };
        if matched_next > next_at {
            push_span(&mut spans, Span::Literal(next_at..matched_next));
        }
        let shared = shared_edge(
            &base_tail[matched_base..],
            &next_tail[matched_next..],
            false,
        );
        debug_assert!(shared >= ANCHOR_BYTES - 3);
        push_span(&mut spans, Span::Copy(matched_base..matched_base + shared));
        base_at = matched_base + shared;
        next_at = matched_next + shared;
    }

    if next_at < next_end {
        push_span(&mut spans, Span::Literal(next_at..next_end));
    }
    if trailing > 0 {
        push_span(&mut spans, Span::Copy(base_end..base.len()));
    }
    spans
}

fn push_span(spans: &mut Vec<Span>, span: Span) {
    match (spans.last_mut(), span) {
        (Some(Span::Copy(last)), Span::Copy(next))
        | (Some(Span::Literal(last)), Span::Literal(next))
            if last.end == next.start =>
        {
            last.end = next.end;
        }
        (_, span) => spans.push(span),
    }
}

/// Compare large equal regions with memcmp and locate a short differing edge
/// within the first unequal block. The returned cut is on UTF-8 boundaries.
fn shared_edge(left: &str, right: &str, trailing: bool) -> usize {
    let edge = |count: usize, len: usize, end: usize| {
        if trailing {
            end - count - len..end - count
        } else {
            count..count + len
        }
    };
    let same = |offset, len| {
        left.as_bytes()[edge(offset, len, left.len())]
            == right.as_bytes()[edge(offset, len, right.len())]
    };
    let end = left.len().min(right.len());
    let mut shared = 0;
    while shared < end {
        let block = (end - shared).min(MATCH_BLOCK);
        if same(shared, block) {
            shared += block;
            continue;
        }
        let mut lo = 0;
        let mut hi = block;
        while hi - lo > 1 {
            let mid = (hi + lo) / 2;
            if same(shared + lo, mid - lo) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        shared += lo;
        break;
    }
    let boundary = |text: &str, shared| {
        text.is_char_boundary(if trailing {
            text.len() - shared
        } else {
            shared
        })
    };
    while !boundary(left, shared) || !boundary(right, shared) {
        shared -= 1;
    }
    shared
}

fn cut(text: &str, at: usize, max_bytes: usize) -> usize {
    let mut end = at.saturating_add(max_bytes).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn anchors(text: &str, at: usize, max_bytes: usize) -> impl Iterator<Item = usize> + '_ {
    let end = cut(text, at, max_bytes);
    std::iter::once(at)
        .chain(
            text[at..end]
                .match_indices("},{")
                .map(move |(pos, _)| at + pos + 2),
        )
        .filter(|&pos| pos + ANCHOR_BYTES <= text.len())
}

fn bytes_at(text: &str, at: usize) -> [u8; ANCHOR_BYTES] {
    text.as_bytes()[at..at + ANCHOR_BYTES]
        .try_into()
        .expect("complete anchor")
}

fn local_anchor(base: &str, next: &str, left: usize, right: usize) -> Option<(usize, usize)> {
    // Try the expected offset first. Most replacements preserve field widths.
    anchors(next, right, LOCAL_BYTES)
        .take(LOCAL_ANCHORS)
        .find_map(|next_at| {
            let offset = next_at - right;
            let base_at = left.checked_add(offset)?;
            let end = base_at.checked_add(ANCHOR_BYTES)?;
            (base.is_char_boundary(base_at)
                && base.as_bytes().get(base_at..end) == Some(&bytes_at(next, next_at)))
            .then_some((base_at, next_at))
        })
}

fn nearby_anchor(base: &str, next: &str, left: usize, right: usize) -> Option<(usize, usize)> {
    let search = |probe: &str, probe_at, look: &str, look_at| {
        let keys: HashMap<_, _> = anchors(probe, probe_at, LOCAL_BYTES)
            .take(LOCAL_ANCHORS)
            .map(|pos| (bytes_at(probe, pos), pos))
            .collect();
        anchors(look, look_at, NEARBY_BYTES)
            .take(NEARBY_ANCHORS)
            .find_map(|pos| keys.get(&bytes_at(look, pos)).map(|&key_at| (key_at, pos)))
    };
    search(next, right, base, left)
        .map(|(next_at, base_at)| (base_at, next_at))
        .or_else(|| search(base, left, next, right))
}

#[cfg(test)]
pub(crate) fn replay(base: &str, wire: &[u8]) -> String {
    assert_eq!(&wire[..4], MAGIC);
    let u32_at = |at: usize| u32::from_le_bytes(wire[at..at + 4].try_into().unwrap()) as usize;
    let expected = u32_at(21);
    let mut output = String::with_capacity(expected);
    let mut at = HEADER_SIZE;
    while at < wire.len() {
        match wire[at] {
            0 => {
                let start = u32_at(at + 1);
                let len = u32_at(at + 5);
                output.push_str(&base[start..start + len]);
                at += 9;
            }
            1 => {
                let len = u32_at(at + 1);
                at += 5;
                output.push_str(std::str::from_utf8(&wire[at..at + len]).unwrap());
                at += len;
            }
            _ => panic!("unknown opcode"),
        }
    }
    assert_eq!(output.len(), expected);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_utf8_edge_bytes_are_never_split() {
        let left = format!(
            "{}猫{}空{}",
            "a".repeat(100),
            "b".repeat(100),
            "c".repeat(100)
        );
        let right = format!(
            "{}犬{}雨{}",
            "a".repeat(100),
            "b".repeat(100),
            "c".repeat(100)
        );
        let wire = encode(&left, &right, ProjectionChannel::Full, 1, 2).unwrap();
        assert_eq!(right, replay(&left, &wire));
        assert_eq!(wire[4], 1);
        assert_eq!(&wire[5..13], &1_u64.to_le_bytes());
        assert_eq!(&wire[13..21], &2_u64.to_le_bytes());
    }

    #[test]
    fn insert_delete_and_replace_restore_exact_json() {
        let row = |id| format!("{{\"row\":{id:06},\"content\":\"{}\"", "日abc🫧".repeat(20)) + "}";
        let baseline: Vec<String> = (0..500).map(row).collect();
        let mut next = baseline.clone();
        next.splice(30..120, [row(900), row(901)]);
        next.splice(250..251, [row(902), row(903)]);
        next[275] = row(904);
        let baseline = format!("[{}]", baseline.join(","));
        let next = format!("[{}]", next.join(","));
        let wire = encode(&baseline, &next, ProjectionChannel::Patch, 51, 52).unwrap();
        assert_eq!(next, replay(&baseline, &wire));
        assert!(wire.len() < next.len() / 10);
    }

    #[test]
    fn only_successful_sends_advance_their_own_channel_and_reconnect_starts_at_text() {
        assert!(ProjectionSpliceVersion::from_query("").is_none());
        assert!(ProjectionSpliceVersion::from_query("3").is_none());
        let mut stream = ProjectionSplices::new(ProjectionSpliceVersion::V1);
        assert!(matches!(
            stream.channel("active_work_projection"),
            Some(ProjectionChannel::Full)
        ));
        assert!(matches!(
            stream.channel("active_work_projection_patch"),
            Some(ProjectionChannel::Patch)
        ));
        assert!(stream.channel("agent_roster").is_none());
        assert!(stream.channel("provider_usage").is_none());
        let v2 = ProjectionSplices::new(ProjectionSpliceVersion::from_query("2").unwrap());
        assert!(matches!(
            v2.channel("agent_roster"),
            Some(ProjectionChannel::Roster)
        ));
        assert!(v2.channel("provider_usage").is_none());
        let full: Arc<str> = format!(
            r#"{{"kind":"active_work_projection","value":"{}"}}"#,
            "日本語".repeat(40)
        )
        .into();
        let patch: Arc<str> = format!(
            r#"{{"kind":"active_work_projection_patch","value":"{}"}}"#,
            "patch".repeat(40)
        )
        .into();
        assert_eq!(
            stream.prepare(ProjectionChannel::Full, &full),
            Some((1, None))
        );
        assert_eq!(
            stream.prepare(ProjectionChannel::Full, &full),
            Some((1, None))
        );
        stream.record_sent(ProjectionChannel::Full, 1, full.clone());
        assert_eq!(
            stream.prepare(ProjectionChannel::Patch, &patch),
            Some((1, None))
        );
        stream.record_sent(ProjectionChannel::Patch, 1, patch.clone());

        let (full_seq, full_wire) = stream.prepare(ProjectionChannel::Full, &full).unwrap();
        let full_wire = full_wire.unwrap();
        assert_eq!(full_seq, 2);
        assert_eq!(full_wire[4], 1);
        assert_eq!(replay(&full, &full_wire), full.as_ref());
        stream.record_sent(ProjectionChannel::Full, full_seq, full.clone());

        let (patch_seq, patch_wire) = stream.prepare(ProjectionChannel::Patch, &patch).unwrap();
        let patch_wire = patch_wire.unwrap();
        assert_eq!(patch_seq, 2);
        assert_eq!(patch_wire[4], 2);
        assert_eq!(replay(&patch, &patch_wire), patch.as_ref());

        let reconnected = ProjectionSplices::new(ProjectionSpliceVersion::V1);
        assert_eq!(
            reconnected.prepare(ProjectionChannel::Full, &full),
            Some((1, None))
        );
        assert_eq!(
            reconnected.prepare(ProjectionChannel::Patch, &patch),
            Some((1, None))
        );
    }

    #[test]
    fn unrelated_or_short_text_uses_the_full_message() {
        assert!(encode("短文", "短文です", ProjectionChannel::Full, 0, 1).is_none());
        assert!(encode(
            &"a".repeat(5000),
            &"b".repeat(5000),
            ProjectionChannel::Full,
            0,
            1
        )
        .is_none());
    }
}
