use super::events::OwnerEvent;
use serde::{Deserialize, Serialize};

pub(super) const OUTPUT_WIRE_HEADER: &str = "x-gwt-owner-output";
pub(super) const OUTPUT_WIRE_VERSION: &str = "screen-delta-v1";

/// A binary frame contains one JSON header line, then the raw terminal output
/// bytes followed by the changed ranges of the plain and ANSI viewports.
#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
    incarnation: u64,
    seq: u64,
    previous_seq: Option<u64>,
    screen_seq: u64,
    data_len: usize,
    screen: Edit,
    screen_ansi: Edit,
}

#[derive(Serialize, Deserialize)]
struct Edit {
    prefix: usize,
    suffix: usize,
    inserted_len: usize,
}

impl Edit {
    fn between(previous: &[u8], next: &[u8]) -> Self {
        let prefix = previous
            .iter()
            .zip(next)
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = previous[prefix..]
            .iter()
            .rev()
            .zip(next[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        Self {
            prefix,
            suffix,
            inserted_len: next.len() - prefix - suffix,
        }
    }

    fn restore(&self, previous: &[u8], bytes: &mut &[u8]) -> Result<Vec<u8>, String> {
        let prefix = previous
            .get(..self.prefix)
            .ok_or("invalid output screen prefix")?;
        let rest = &previous[self.prefix..];
        let suffix = rest
            .get(rest.len().saturating_sub(self.suffix)..)
            .filter(|suffix| suffix.len() == self.suffix)
            .ok_or("invalid output screen suffix")?;
        let inserted = take_bytes(bytes, self.inserted_len)?;
        Ok([prefix, inserted, suffix].concat())
    }
}

fn take_bytes<'a>(bytes: &mut &'a [u8], len: usize) -> Result<&'a [u8], String> {
    let (taken, remainder) = bytes
        .split_at_checked(len)
        .ok_or("truncated owner output")?;
    *bytes = remainder;
    Ok(taken)
}

struct Screen {
    id: String,
    incarnation: u64,
    seq: u64,
    plain: String,
    ansi: Vec<u8>,
}

/// The sender and receiver each retain one viewport per connection. Any
/// different pane or missing predecessor gets a full viewport.
#[derive(Default)]
pub(super) struct OutputCodec {
    previous: Option<Screen>,
}

impl OutputCodec {
    fn base(&self, id: &str, incarnation: u64, previous_seq: Option<u64>) -> (&[u8], &[u8]) {
        self.previous
            .as_ref()
            .filter(|prior| {
                id == prior.id
                    && incarnation == prior.incarnation
                    && previous_seq == Some(prior.seq)
            })
            .map_or((&[], &[]), |prior| {
                (prior.plain.as_bytes(), prior.ansi.as_slice())
            })
    }

    pub(super) fn encode(&mut self, event: OwnerEvent) -> Option<Vec<u8>> {
        let OwnerEvent::Output {
            id,
            incarnation,
            data,
            seq,
            previous_seq,
            screen,
            screen_ansi,
            screen_seq,
        } = event
        else {
            return None;
        };
        let (plain_base, ansi_base) = self.base(&id, incarnation, previous_seq);
        let header = Header {
            id,
            incarnation,
            seq,
            previous_seq,
            screen_seq,
            data_len: data.len(),
            screen: Edit::between(plain_base, screen.as_bytes()),
            screen_ansi: Edit::between(ansi_base, &screen_ansi),
        };
        let mut wire = serde_json::to_vec(&header).expect("owner output header serializes");
        wire.push(b'\n');
        wire.extend_from_slice(&data);
        wire.extend_from_slice(
            &screen.as_bytes()[header.screen.prefix..screen.len() - header.screen.suffix],
        );
        wire.extend_from_slice(
            &screen_ansi[header.screen_ansi.prefix..screen_ansi.len() - header.screen_ansi.suffix],
        );
        self.previous = Some(Screen {
            id: header.id,
            incarnation,
            seq,
            plain: screen,
            ansi: screen_ansi,
        });
        Some(wire)
    }

    pub(super) fn decode(&mut self, wire: &[u8]) -> Result<OwnerEvent, String> {
        let boundary = wire
            .iter()
            .position(|&byte| byte == b'\n')
            .ok_or("missing owner output header")?;
        let header: Header =
            serde_json::from_slice(&wire[..boundary]).map_err(|error| error.to_string())?;
        let mut bytes = &wire[boundary + 1..];
        let data = take_bytes(&mut bytes, header.data_len)?.to_vec();
        let (plain_base, ansi_base) =
            self.base(&header.id, header.incarnation, header.previous_seq);
        let screen = String::from_utf8(header.screen.restore(plain_base, &mut bytes)?)
            .map_err(|error| error.to_string())?;
        let screen_ansi = header.screen_ansi.restore(ansi_base, &mut bytes)?;
        if !bytes.is_empty() {
            return Err("unexpected bytes after owner output".into());
        }
        self.previous = Some(Screen {
            id: header.id.clone(),
            incarnation: header.incarnation,
            seq: header.seq,
            plain: screen.clone(),
            ansi: screen_ansi.clone(),
        });
        Ok(OwnerEvent::Output {
            id: header.id,
            incarnation: header.incarnation,
            data,
            seq: header.seq,
            previous_seq: header.previous_seq,
            screen,
            screen_ansi,
            screen_seq: header.screen_seq,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn output(
        id: &str,
        incarnation: u64,
        seq: u64,
        previous_seq: Option<u64>,
        screen: &str,
    ) -> OwnerEvent {
        OwnerEvent::Output {
            id: id.into(),
            incarnation,
            data: vec![0, 255, 27, 10, 128],
            seq,
            previous_seq,
            screen: screen.to_string(),
            screen_ansi: screen.bytes().chain([0, 255, 27, 10]).collect(),
            screen_seq: seq + 1,
        }
    }

    #[test]
    fn private_output_wire_reconstructs_changed_and_unchanged_screens() {
        let mut send = OutputCodec::default();
        let mut receive = OutputCodec::default();
        let prefix = "same\r\n日本語".repeat(500);
        let suffix = "same tail".repeat(500);
        let before = format!("{prefix}旧{suffix}");
        let after = format!("{prefix}新{suffix}");
        let mut initial_len = 0;
        for (seq, previous_seq, screen) in [
            (2, None, &before),
            (5, Some(2), &after),
            (12, Some(5), &after),
        ] {
            let event = output("pane", 42, seq, previous_seq, screen);
            let expected = serde_json::to_value(&event).unwrap();
            let wire = send.encode(event).unwrap();
            if seq == 2 {
                initial_len = wire.len();
            } else {
                assert!(wire.len() < initial_len / 10);
            }
            assert_eq!(
                serde_json::to_value(receive.decode(&wire).unwrap()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn private_output_wire_anchors_after_switch_gap_or_reconnect() {
        let mut send = OutputCodec::default();
        let mut receive = OutputCodec::default();
        let screen = "large original view".repeat(100);
        let old = send.encode(output("pane", 1, 2, None, &screen)).unwrap();
        receive.decode(&old).unwrap();
        let edited = send.encode(output("pane", 1, 4, Some(2), &screen)).unwrap();
        assert!(OutputCodec::default().decode(&edited).is_err());
        receive.decode(&edited).unwrap();
        for event in [
            output("other", 1, 7, Some(4), &screen),
            output("pane", 2, 8, Some(7), &screen),
            output("pane", 2, 20, Some(19), &screen),
            output("pane", 3, 21, Some(20), &screen),
        ] {
            let expected = serde_json::to_value(&event).unwrap();
            let wire = send.encode(event).unwrap();
            assert_eq!(
                serde_json::to_value(OutputCodec::default().decode(&wire).unwrap()).unwrap(),
                expected
            );
        }
    }
}
