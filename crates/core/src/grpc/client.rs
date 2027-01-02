//! The gRPC client of the game (`GameTelemetryService` of `api.proto` of the
//! official SDK), without TLS, with the passphrase in the metadata of each
//! call. The game has no reflection, thus the client has the fixed paths.
//! Each call has its own connection: a drop of the call closes it.

use std::error::Error;
use std::net::SocketAddr;

use bytes::{Buf, Bytes};
use http::header::AUTHORIZATION;
use http::uri::PathAndQuery;
use http::{HeaderMap, Uri};
use tonic::client::Grpc;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder, Streaming};
use tonic::metadata::MetadataMap;
use tonic::transport::{Channel, Endpoint};
use tonic::{Extensions, Request, Status};
use tonic_prost::ProstCodec;

use super::passphrase::GameTelemetryPassphrase;

const TELEMETRY_STREAM_PATH: &str = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream";
const TRIGGER_GAME_ACTION_PATH: &str =
    "/sc.game.telemetry.v1.GameTelemetryService/TriggerGameAction";

/// Far above the frames of the game (`maximum_frame_bytes` of the catalog of
/// SAM). The limit bounds the memory for a server that sends a wrong length.
const MAXIMUM_MESSAGE_LENGTH: usize = 1024 * 1024;

#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct TriggerGameActionRequest {
    #[prost(string, tag = "1")]
    pub(super) action_name: String,
    #[prost(uint32, optional, tag = "2")]
    pub(super) hold_ms: Option<u32>,
}

/// Without the field `message`, which the program does not use
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct TriggerGameActionResponse {
    #[prost(int32, tag = "1")]
    pub(super) status: i32,
}

/// True when the connection to the game failed. False for a status of the game
/// and for a message that the client cannot read.
pub(super) fn is_connection_error(status: &Status) -> bool {
    status.source().is_some()
}

pub(super) struct GameClient {
    client: Grpc<Channel>,
    metadata: MetadataMap,
}

impl GameClient {
    pub(super) async fn connect(
        address: SocketAddr,
        passphrase: &GameTelemetryPassphrase,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let uri = Uri::builder()
            .scheme("http")
            .authority(address.to_string())
            .path_and_query("/")
            .build()?;
        let channel = Endpoint::from(uri).connect().await?;
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, passphrase.authorization_value());
        Ok(Self {
            client: Grpc::new(channel).max_decoding_message_size(MAXIMUM_MESSAGE_LENGTH),
            metadata: MetadataMap::from_headers(headers),
        })
    }

    async fn ready(&mut self) -> Result<(), Status> {
        self.client
            .ready()
            .await
            .map_err(|error| Status::from_error(error.into()))
    }

    /// The frames of the game as they arrive, not decoded (decision 47 of the
    /// Remote Control Program)
    pub(super) async fn telemetry_stream(mut self) -> Result<Streaming<Bytes>, Status> {
        self.ready().await?;
        let request = Request::from_parts(self.metadata, Extensions::default(), ());
        let response = self
            .client
            .server_streaming(
                request,
                PathAndQuery::from_static(TELEMETRY_STREAM_PATH),
                RawFrameCodec,
            )
            .await?;
        Ok(response.into_inner())
    }

    pub(super) async fn trigger_game_action(
        mut self,
        message: TriggerGameActionRequest,
    ) -> Result<TriggerGameActionResponse, Status> {
        self.ready().await?;
        let request = Request::from_parts(self.metadata, Extensions::default(), message);
        let response = self
            .client
            .unary(
                request,
                PathAndQuery::from_static(TRIGGER_GAME_ACTION_PATH),
                ProstCodec::default(),
            )
            .await?;
        Ok(response.into_inner())
    }
}

/// An empty request message, and the bytes of each response message
struct RawFrameCodec;

impl Codec for RawFrameCodec {
    type Encode = ();
    type Decode = Bytes;
    type Encoder = Self;
    type Decoder = Self;

    fn encoder(&mut self) -> Self::Encoder {
        Self
    }

    fn decoder(&mut self) -> Self::Decoder {
        Self
    }
}

impl Encoder for RawFrameCodec {
    type Item = ();
    type Error = Status;

    fn encode(&mut self, (): (), _destination: &mut EncodeBuf<'_>) -> Result<(), Status> {
        Ok(())
    }
}

impl Decoder for RawFrameCodec {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, source: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(source.copy_to_bytes(source.remaining())))
    }
}
