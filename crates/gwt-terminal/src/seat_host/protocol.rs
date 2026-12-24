//! Wire format between a seat host and its owner.
//!
//! Every connection starts with one [`Hello`] and one [`Welcome`] and then
//! serves a single [`Role`]. A frame is a 4-byte big-endian length, a 1-byte
//! kind and the body: raw bytes for terminal data, JSON for everything else.

use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    path::PathBuf,
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::pty::SpawnConfig;

/// Bumped only when an older host can no longer be driven. A live host keeps
/// the version it was started with, so additions must stay optional.
pub const SEAT_HOST_PROTOCOL: u32 = 1;

/// Terminal bytes travel in chunks no larger than this.
pub const MAX_DATA_FRAME: usize = 64 * 1024;
/// A screen snapshot is the largest body.
const MAX_FRAME: usize = 64 * 1024 * 1024;

pub const FRAME_JSON: u8 = 1;
pub const FRAME_DATA: u8 = 2;
pub const FRAME_EOF: u8 = 3;

/// Launch request, sent once on the host's standard input so that neither the
/// environment nor the token appears in its arguments.
#[derive(Clone, Serialize, Deserialize)]
pub struct LaunchRequest {
    pub protocol: u32,
    pub seat_id: String,
    pub dir: PathBuf,
    pub socket: PathBuf,
    pub token: String,
    pub labels: BTreeMap<String, String>,
    pub orphan_grace_ms: Option<u64>,
    pub config: SpawnConfig,
}

/// Marks the host's reply line, so that anything a runtime prints before it is
/// not mistaken for one.
pub const LAUNCH_REPLY_PREFIX: &str = "gwt-seat-host:";

/// One line on the host's standard output, after which it is closed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LaunchReply {
    Ready {
        host_pid: u32,
        child_pid: u32,
    },
    Failed {
        reason: String,
        /// Whether the operating system was asked to start the child.
        attempted: bool,
    },
}

/// Durable description of a live seat, written by its host and removed when
/// the host ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatRecord {
    pub protocol: u32,
    pub version: String,
    pub seat_id: String,
    pub socket: PathBuf,
    pub token: String,
    pub host_pid: u32,
    pub child_pid: u32,
    pub started_at_ms: u64,
    pub labels: BTreeMap<String, String>,
}

impl SeatRecord {
    pub const FILE_NAME: &'static str = "seat.json";

    pub fn load(dir: &std::path::Path) -> io::Result<Self> {
        let bytes = std::fs::read(dir.join(Self::FILE_NAME))?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Terminal output until the PTY ends.
    Output,
    /// Terminal input, one acknowledged write at a time.
    Input,
    /// Requests from the owner. While one is open the seat has an owner.
    Control,
    /// One [`SeatExit`] once the direct child ended.
    Watch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub token: String,
    pub role: Role,
    /// Groups the connections of one owner. They end when its control
    /// connection does.
    pub owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u32,
    pub version: String,
    pub seat_id: String,
    pub host_pid: u32,
    pub child_pid: u32,
    pub cols: u16,
    pub rows: u16,
    /// Present when the connection is refused.
    #[serde(default)]
    pub refused: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum ControlRequest {
    Resize {
        id: u64,
        cols: u16,
        rows: u16,
    },
    /// The owner ordered the seat's end but still wants its exit status and
    /// last output. Without this, a host keeps both for a returning owner.
    End {
        id: u64,
    },
    /// The owner is done with the seat: stop what still runs and end the host.
    Release {
        id: u64,
    },
    /// What the next owner needs to take the seat over. The host keeps it in
    /// memory only, without reading it, and does not answer.
    Note {
        note: String,
    },
}

/// Answers one [`ControlRequest`]. The first reply, with id 0, confirms that
/// the seat has recorded its owner.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ControlReply {
    pub id: u64,
    #[serde(default)]
    pub error: Option<String>,
    /// The newest [`ControlRequest::Note`], only in the first reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatExit {
    pub code: u32,
    pub signal: Option<String>,
    /// The host could not observe the exit.
    #[serde(default)]
    pub error: Option<String>,
}

pub fn write_frame(writer: &mut impl Write, kind: u8, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len()).map_err(io::Error::other)?;
    // One buffer keeps small frames in one write.
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.push(kind);
    frame.extend_from_slice(body);
    writer.write_all(&frame)?;
    writer.flush()
}

pub fn read_frame(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 5];
    reader.read_exact(&mut header)?;
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("seat host frame of {len} bytes exceeds the limit"),
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok((header[4], body))
}

pub fn write_json(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(io::Error::other)?;
    write_frame(writer, FRAME_JSON, &body)
}

pub fn read_json<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let (kind, body) = read_frame(reader)?;
    if kind != FRAME_JSON {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected a JSON seat host frame, got kind {kind}"),
        ));
    }
    serde_json::from_slice(&body).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_reject_oversized_lengths() {
        let mut wire = Vec::new();
        write_frame(&mut wire, FRAME_DATA, b"\x1b[31mred").unwrap();
        write_json(
            &mut wire,
            &ControlRequest::Resize {
                id: 1,
                cols: 90,
                rows: 30,
            },
        )
        .unwrap();
        let mut reader = wire.as_slice();
        assert_eq!(
            read_frame(&mut reader).unwrap(),
            (FRAME_DATA, b"\x1b[31mred".to_vec())
        );
        assert!(matches!(
            read_json(&mut reader).unwrap(),
            ControlRequest::Resize {
                id: 1,
                cols: 90,
                rows: 30
            }
        ));

        let mut oversized = u32::MAX.to_be_bytes().to_vec();
        oversized.push(FRAME_DATA);
        assert_eq!(
            read_frame(&mut oversized.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn welcome_accepts_fields_a_newer_host_adds() {
        let welcome: Welcome = serde_json::from_str(
            r#"{"protocol":1,"version":"9","seat_id":"s","host_pid":1,"child_pid":2,
                "cols":80,"rows":24,"added_later":true}"#,
        )
        .unwrap();
        assert!(welcome.refused.is_none());
    }
}
