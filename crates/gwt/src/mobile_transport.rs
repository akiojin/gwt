//! Wire commands for the authenticated mobile transport.

use serde::Deserialize;

use crate::mobile_host::transport::MAX_FRAME_BYTES;

/// Decoded payload. The caller supplies the authenticated session and Project
/// and authorizes the command before processing it.
pub enum MobileCommand {
    SnapshotResync,
    TerminalInput {
        window: String,
        data: String,
        sequence: u64,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("invalid mobile command frame")]
pub struct InvalidMobileCommand;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WireCommand {
    SnapshotResync {},
    TerminalInput {
        window: String,
        data: String,
        sequence: String,
    },
}

/// Decode a bounded text message from the DataChannel.
pub fn decode_command(frame: &[u8], binary: bool) -> Result<MobileCommand, InvalidMobileCommand> {
    if binary || frame.len() > MAX_FRAME_BYTES {
        return Err(InvalidMobileCommand);
    }
    // Serde's internally tagged enums also accept positional arrays.
    if frame
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'{')
    {
        return Err(InvalidMobileCommand);
    }

    match serde_json::from_slice(frame).map_err(|_| InvalidMobileCommand)? {
        WireCommand::SnapshotResync {} => Ok(MobileCommand::SnapshotResync),
        WireCommand::TerminalInput {
            window,
            data,
            sequence,
        } => {
            if !sequence.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(InvalidMobileCommand);
            }
            let sequence = sequence.parse().map_err(|_| InvalidMobileCommand)?;
            Ok(MobileCommand::TerminalInput {
                window,
                data,
                sequence,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_command, MobileCommand};
    use crate::mobile_host::transport::MAX_FRAME_BYTES;

    #[test]
    fn decodes_only_the_mobile_command_payload() {
        assert!(matches!(
            decode_command(br#"{"type":"snapshot_resync"}"#, false),
            Ok(MobileCommand::SnapshotResync)
        ));
        for sequence in [0, u64::MAX] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"日本\r","sequence":"{sequence}"}}"#
            );
            assert!(matches!(
                decode_command(frame.as_bytes(), false),
                Ok(MobileCommand::TerminalInput { window, data, sequence: decoded })
                    if window == "pane-1" && data == "日本\r" && decoded == sequence
            ));
        }
    }

    #[test]
    fn rejects_binary_malformed_and_oversized_frames() {
        let snapshot = br#"{"type":"snapshot_resync"}"#;
        assert!(decode_command(snapshot, true).is_err());
        assert!(decode_command(b"{", false).is_err());
        let mut invalid_utf8 =
            br#"{"type":"terminal_input","window":"pane-1","sequence":"0","data":""#.to_vec();
        invalid_utf8.extend_from_slice(b"\xff\"}");
        assert!(decode_command(&invalid_utf8, false).is_err());

        let mut frame = snapshot.to_vec();
        frame.resize(MAX_FRAME_BYTES, b' ');
        assert!(decode_command(&frame, false).is_ok());
        frame.push(b' ');
        assert!(decode_command(&frame, false).is_err());
    }

    #[test]
    fn rejects_extra_authority_generic_commands_and_duplicate_fields() {
        for frame in [
            r#"{"type":"snapshot_resync","project":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","client":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","session":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","sequence":"1"}"#,
            r#"{"type":"snapshot_resync","type":"snapshot_resync"}"#,
            r#"{"type":"frontend_ready"}"#,
            r#"{"type":"pane_send_input","id":"pane-1","data":""}"#,
            r#"{"type":"stop_window","id":"pane-1"}"#,
            r#"{"type":"unknown"}"#,
            r#"["snapshot_resync"]"#,
            r#"["terminal_input","pane-1","","0"]"#,
        ] {
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }

    #[test]
    fn requires_a_decimal_u64_string_for_the_sequence() {
        for sequence in [
            r#""""#,
            r#""+1""#,
            r#""-1""#,
            r#"" 1""#,
            r#""1 ""#,
            r#""1e0""#,
            r#""18446744073709551616""#,
            "1",
        ] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"","sequence":{sequence}}}"#
            );
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }
}
