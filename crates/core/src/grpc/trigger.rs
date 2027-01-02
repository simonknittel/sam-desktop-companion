//! `TriggerGameAction` of the gRPC interface of the game (see
//! "TriggerGameAction" in
//! `docs/architecture/remote-control-program/grpc-interface.md` of SAM)

use std::net::SocketAddr;
use std::time::Duration;

use tonic::{Code, Status};

use super::client::{GameClient, TriggerGameActionRequest, is_connection_error};
use super::passphrase::GameTelemetryPassphrase;
use crate::protocol::{ActionResult, ActionResultReason};

/// The status of the response for an applied action
const STATUS_OK: i32 = 1;

/// What a trigger call gave
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TriggerOutcome {
    /// The status of the response. 1 is OK. A response without the field
    /// gives 0.
    Status(i32),
    /// The game refused the passphrase (`UNAUTHENTICATED`)
    Unauthenticated,
    /// No connection to the game. The game did not get the request.
    NotReached,
    /// The game got the request, but did not answer in time, or the
    /// connection failed before the answer. The game can have applied the
    /// action.
    NotAnswered,
    /// A gRPC status other than `OK` and `UNAUTHENTICATED`
    GrpcStatus(u32),
    ResponseNotValid,
}

impl TriggerOutcome {
    fn from_status(status: &Status) -> Self {
        if is_connection_error(status) {
            return Self::NotAnswered;
        }
        match status.code() {
            Code::Unauthenticated => Self::Unauthenticated,
            // The status of the gRPC client for a response that it cannot read
            Code::Internal | Code::OutOfRange => Self::ResponseNotValid,
            code => Self::GrpcStatus(code as u32),
        }
    }

    /// The result for SAM (see "TriggerGameAction" of the concept)
    pub(crate) fn to_result(&self) -> (ActionResult, Option<ActionResultReason>) {
        let reason = match self {
            Self::Status(STATUS_OK) => return (ActionResult::Applied, None),
            Self::Status(2) => ActionResultReason::UnknownAction,
            Self::Status(3) => ActionResultReason::ActionMapInactive,
            Self::Status(4) => ActionResultReason::RateLimited,
            Self::Status(5) => ActionResultReason::Failed,
            Self::Status(6) => ActionResultReason::HoldNotAllowed,
            Self::Status(7) => ActionResultReason::Filtered,
            Self::Status(status) => ActionResultReason::GameStatus(*status),
            Self::Unauthenticated => ActionResultReason::PassphraseWrong,
            Self::NotReached => ActionResultReason::GameNotConnected,
            Self::NotAnswered => ActionResultReason::GameNotAnswered,
            Self::GrpcStatus(status) => ActionResultReason::GrpcStatus(*status),
            Self::ResponseNotValid => ActionResultReason::ResponseNotValid,
        };
        (ActionResult::Failed, Some(reason))
    }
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
    let connecting = GameClient::connect(address, passphrase);
    let client = match tokio::time::timeout(connect_timeout, connecting).await {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => {
            tracing::debug!(%error, "the trigger of the game action did not connect");
            return TriggerOutcome::NotReached;
        }
        Err(_) => return TriggerOutcome::NotReached,
    };

    let request = TriggerGameActionRequest {
        action_name: action_name.to_owned(),
        hold_ms: hold_milliseconds,
    };
    match tokio::time::timeout(answer_timeout, client.trigger_game_action(request)).await {
        Ok(Ok(response)) => TriggerOutcome::Status(response.status),
        Ok(Err(status)) => {
            tracing::debug!(%status, "the trigger of the game action failed");
            TriggerOutcome::from_status(&status)
        }
        Err(_) => TriggerOutcome::NotAnswered,
    }
}

#[cfg(test)]
mod tests {
    use tonic::Status;

    use super::TriggerOutcome;
    use crate::protocol::ActionResult;

    #[test]
    fn maps_the_statuses_of_the_game_to_the_reasons_of_the_result() {
        let reason = |outcome: TriggerOutcome| {
            let (result, reason) = outcome.to_result();
            (result, reason.map(|reason| reason.to_string()))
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
            reason(TriggerOutcome::GrpcStatus(12)).1.as_deref(),
            Some("grpc_status_12")
        );
    }

    #[test]
    fn maps_the_grpc_statuses_of_the_game() {
        for (status, expected) in [
            (
                Status::unauthenticated("wrong"),
                TriggerOutcome::Unauthenticated,
            ),
            (Status::unimplemented("old"), TriggerOutcome::GrpcStatus(12)),
            (
                Status::internal("not valid"),
                TriggerOutcome::ResponseNotValid,
            ),
            (
                Status::from_error("the connection failed".into()),
                TriggerOutcome::NotAnswered,
            ),
        ] {
            assert_eq!(TriggerOutcome::from_status(&status), expected);
        }
    }
}
