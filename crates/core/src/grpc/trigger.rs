//! `TriggerGameAction` of the gRPC interface of the game (see
//! "TriggerGameAction" in
//! `docs/architecture/remote-control-program/grpc-interface.md` of SAM). Each
//! call has its own connection. The wire format of `api.proto` of the
//! official SDK: the request has the name of the action in field 1 and the
//! hold time in milliseconds in field 2. The response has the status in
//! field 1.

use std::net::SocketAddr;
use std::time::Duration;

use super::call::{CallError, OK_STATUS, UNAUTHENTICATED_STATUS, call, connect, grpc_status};
use super::framing::MessageDecoder;
use super::passphrase::GameTelemetryPassphrase;
use crate::protocol::{ActionResult, ActionResultReason};

const TRIGGER_GAME_ACTION_PATH: &str =
    "/sc.game.telemetry.v1.GameTelemetryService/TriggerGameAction";

/// The status of the response for an applied action
const STATUS_OK: u64 = 1;

/// The tags of the protobuf wire format: the field number and the wire type
const ACTION_NAME_TAG: u8 = (1 << 3) | 2;
const HOLD_MILLISECONDS_TAG: u8 = 2 << 3;
const STATUS_FIELD_NUMBER: u64 = 1;

const VARINT_WIRE_TYPE: u64 = 0;
const FIXED_64_WIRE_TYPE: u64 = 1;
const LENGTH_DELIMITED_WIRE_TYPE: u64 = 2;
const FIXED_32_WIRE_TYPE: u64 = 5;

/// What a trigger call gave
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TriggerOutcome {
    /// The status of the response. 1 is OK. A response without the field
    /// gives 0.
    Status(u64),
    /// The game refused the passphrase (`UNAUTHENTICATED`)
    Unauthenticated,
    /// No connection to the game. The game did not get the request.
    NotReached,
    /// The game got the request, but did not answer in time, or the
    /// connection failed before the answer. The game can have applied the
    /// action.
    NotAnswered,
    /// A gRPC status other than `OK`, or a response that is not valid
    GrpcStatus(String),
    ResponseNotValid,
}

/// A reason of the format of the protocol
fn reason(text: &str) -> Option<ActionResultReason> {
    ActionResultReason::parse(text).ok()
}

impl TriggerOutcome {
    /// The result for SAM (see "TriggerGameAction" of the concept)
    pub(crate) fn to_result(&self) -> (ActionResult, Option<ActionResultReason>) {
        let reason = match self {
            Self::Status(STATUS_OK) => return (ActionResult::Applied, None),
            Self::Status(2) => reason("unknown_action"),
            Self::Status(3) => reason("action_map_inactive"),
            Self::Status(4) => reason("rate_limited"),
            Self::Status(5) => reason("failed"),
            Self::Status(6) => reason("hold_not_allowed"),
            Self::Status(7) => reason("filtered"),
            Self::Status(status) => reason(&format!("status_{status}")),
            Self::Unauthenticated => reason("passphrase_wrong"),
            Self::NotReached => reason("game_not_connected"),
            Self::NotAnswered => reason("game_not_answered"),
            Self::GrpcStatus(status) => {
                reason(&format!("grpc_status_{status}")).or_else(|| reason("response_not_valid"))
            }
            Self::ResponseNotValid => reason("response_not_valid"),
        };
        (ActionResult::Failed, reason)
    }
}

/// The varint of the protobuf wire format
fn put_varint(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        // The low 7 bits with the flag of a next byte
        bytes.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

/// The varint at the start of the bytes, and the rest. None for a varint
/// that is not complete or longer than 10 bytes.
fn take_varint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut value = 0u64;
    for (index, &byte) in bytes.iter().enumerate().take(10) {
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, &bytes[index + 1..]));
        }
    }
    None
}

fn encode_request(action_name: &str, hold_milliseconds: Option<u32>) -> Vec<u8> {
    let mut message = Vec::with_capacity(action_name.len() + 8);
    message.push(ACTION_NAME_TAG);
    put_varint(&mut message, action_name.len() as u64);
    message.extend_from_slice(action_name.as_bytes());
    if let Some(hold_milliseconds) = hold_milliseconds {
        message.push(HOLD_MILLISECONDS_TAG);
        put_varint(&mut message, u64::from(hold_milliseconds));
    }
    message
}

/// The status in field 1. The other fields, for example a message, are
/// skipped. None for a message that is not valid.
fn decode_status(mut message: &[u8]) -> Option<u64> {
    let mut status = 0;
    while !message.is_empty() {
        let (tag, rest) = take_varint(message)?;
        let (field_number, wire_type) = (tag >> 3, tag & 0x7);
        message = match wire_type {
            VARINT_WIRE_TYPE => {
                let (value, rest) = take_varint(rest)?;
                if field_number == STATUS_FIELD_NUMBER {
                    status = value;
                }
                rest
            }
            FIXED_64_WIRE_TYPE => rest.get(8..)?,
            LENGTH_DELIMITED_WIRE_TYPE => {
                let (length, rest) = take_varint(rest)?;
                rest.get(usize::try_from(length).ok()?..)?
            }
            FIXED_32_WIRE_TYPE => rest.get(4..)?,
            _ => return None,
        };
    }
    Some(status)
}

/// Triggers the action in the game. `connect_timeout` is for the connection,
/// `answer_timeout` for the answer after the send.
pub(crate) async fn trigger_game_action(
    address: SocketAddr,
    passphrase: &GameTelemetryPassphrase,
    action_name: &str,
    hold_milliseconds: Option<u32>,
    connect_timeout: Duration,
    answer_timeout: Duration,
) -> TriggerOutcome {
    let connection = match tokio::time::timeout(connect_timeout, connect(address)).await {
        Ok(Ok(connection)) => connection,
        Ok(Err(error)) => {
            tracing::debug!(%error, "the trigger of the game action did not connect");
            return TriggerOutcome::NotReached;
        }
        Err(_) => return TriggerOutcome::NotReached,
    };

    let request = encode_request(action_name, hold_milliseconds);
    let answer = async {
        let mut open_call = match call(connection, TRIGGER_GAME_ACTION_PATH, passphrase, &request)
            .await
        {
            Ok(open_call) => open_call,
            Err(error) if error.is_unauthenticated() => return TriggerOutcome::Unauthenticated,
            Err(CallError::Refused {
                grpc_status: Some(grpc_status),
                ..
            }) => return TriggerOutcome::GrpcStatus(grpc_status),
            Err(error) => {
                tracing::debug!(%error, "the game did not answer the trigger of the game action");
                return TriggerOutcome::NotAnswered;
            }
        };

        let mut decoder = MessageDecoder::default();
        while let Some(chunk) = open_call.body.data().await {
            let Ok(chunk) = chunk else {
                return TriggerOutcome::NotAnswered;
            };
            let _ = open_call.body.flow_control().release_capacity(chunk.len());
            decoder.push(&chunk);
        }
        let trailers = match open_call.body.trailers().await {
            Ok(trailers) => trailers,
            Err(_) => return TriggerOutcome::NotAnswered,
        };
        match trailers.as_ref().and_then(grpc_status) {
            Some(OK_STATUS) => {}
            Some(UNAUTHENTICATED_STATUS) => return TriggerOutcome::Unauthenticated,
            Some(grpc_status) => return TriggerOutcome::GrpcStatus(grpc_status.to_owned()),
            None => return TriggerOutcome::ResponseNotValid,
        }

        match decoder.next_message() {
            Ok(Some(message)) => decode_status(&message)
                .map_or(TriggerOutcome::ResponseNotValid, TriggerOutcome::Status),
            Ok(None) | Err(_) => TriggerOutcome::ResponseNotValid,
        }
    };
    tokio::time::timeout(answer_timeout, answer)
        .await
        .unwrap_or(TriggerOutcome::NotAnswered)
}

#[cfg(test)]
mod tests {
    use super::{TriggerOutcome, decode_status, encode_request, take_varint};
    use crate::protocol::ActionResult;

    #[test]
    fn encodes_the_name_and_the_hold_time_like_the_test_of_the_game() {
        assert_eq!(
            encode_request("v_lights_on", None),
            [&[0x0a, 11][..], b"v_lights_on"].concat()
        );
        // 300 is 0xac 0x02 as a varint
        assert_eq!(
            encode_request("v_invoke_ping", Some(300)),
            [&[0x0a, 13][..], b"v_invoke_ping", &[0x10, 0xac, 0x02]].concat()
        );
    }

    #[test]
    fn decodes_the_status_and_skips_the_other_fields() {
        assert_eq!(decode_status(&[0x08, 0x01]), Some(1));
        assert_eq!(decode_status(&[]), Some(0));
        // A message in field 2 before the status
        assert_eq!(
            decode_status(&[0x12, 0x02, b'o', b'k', 0x08, 0x04]),
            Some(4)
        );
        assert_eq!(decode_status(&[0x08]), None);
        assert_eq!(decode_status(&[0x12, 0x05, b'o']), None);
        assert_eq!(take_varint(&[0xff; 11]), None);
    }

    #[test]
    fn maps_the_statuses_of_the_game_to_the_reasons_of_the_result() {
        let reason = |outcome: TriggerOutcome| {
            let (result, reason) = outcome.to_result();
            (result, reason.map(|reason| reason.as_str().to_owned()))
        };
        assert_eq!(
            reason(TriggerOutcome::Status(1)),
            (ActionResult::Applied, None)
        );
        for (status, expected) in [
            (2, "unknown_action"),
            (3, "action_map_inactive"),
            (4, "rate_limited"),
            (5, "failed"),
            (6, "hold_not_allowed"),
            (7, "filtered"),
            (0, "status_0"),
            (42, "status_42"),
        ] {
            assert_eq!(
                reason(TriggerOutcome::Status(status)),
                (ActionResult::Failed, Some(expected.to_owned()))
            );
        }
        assert_eq!(
            reason(TriggerOutcome::Unauthenticated).1.as_deref(),
            Some("passphrase_wrong")
        );
        assert_eq!(
            reason(TriggerOutcome::GrpcStatus("12".to_owned()))
                .1
                .as_deref(),
            Some("grpc_status_12")
        );
        // A status text that is not a number
        assert_eq!(
            reason(TriggerOutcome::GrpcStatus("Bad".to_owned()))
                .1
                .as_deref(),
            Some("response_not_valid")
        );
    }
}
