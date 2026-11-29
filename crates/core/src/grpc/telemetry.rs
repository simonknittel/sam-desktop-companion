//! Our own definitions of the messages of `TelemetryStream` of LIVE 4.10.3
//! (build 13220821), only with the fields of version 1 of the capabilities.
//! The game has no reflection, thus the field numbers come from the
//! recordings of 2026-11-29 (see the field map in
//! `docs/remote-control-program/grpc-interface.md` of SAM). The names are our
//! names. `scripts/record-grpc-telemetry.py` records the raw messages for the
//! research of a different build.
//!
//! - The decode ignores the fields that these definitions do not have, for
//!   example the vehicle name with its entity id (3.2.1), the weapons (4)
//!   and the events (5). Thus they never leave the machine.
//! - Proto3 does not send a field with its default value: an absent number
//!   is 0, an absent flag is false, and an absent text is empty.
//! - The enums of the game stay numbers (`int32`): the recordings show the
//!   meaning of only some values.

/// One message of the stream
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct TelemetryFrame {
    /// Present only while the player sits in a powered vehicle
    #[prost(message, optional, tag = "3")]
    pub(super) vehicle: Option<Vehicle>,
    #[prost(message, optional, tag = "6")]
    pub(super) player: Option<Player>,
}

/// Field 3
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Vehicle {
    #[prost(message, optional, tag = "2")]
    pub(super) details: Option<VehicleDetails>,
}

/// Field 3.2
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct VehicleDetails {
    /// For example `AEGS_Tiburon`
    #[prost(string, tag = "2")]
    pub(super) class_name: String,
    #[prost(message, optional, tag = "8")]
    pub(super) flight: Option<VehicleFlight>,
}

/// Field 3.2.8
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct VehicleFlight {
    #[prost(message, optional, tag = "3")]
    pub(super) instruments: Option<FlightInstruments>,
}

/// Field 3.2.8.3
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct FlightInstruments {
    /// In m/s
    #[prost(float, tag = "1")]
    pub(super) speed: f32,
    /// A ratio from 0 to 1
    #[prost(float, tag = "2")]
    pub(super) hydrogen_fuel: f32,
    #[prost(message, optional, tag = "4")]
    pub(super) g_load: Option<GLoad>,
    #[prost(message, optional, tag = "5")]
    pub(super) boost: Option<Boost>,
    /// In m. The largest float value (`FLT_MAX`) in space.
    #[prost(float, tag = "7")]
    pub(super) altitude_above_ground: f32,
}

/// Field 3.2.8.3.4. Field 2 is the maximum, which version 1 does not use.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct GLoad {
    #[prost(float, tag = "1")]
    pub(super) current: f32,
}

/// Field 3.2.8.3.5
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Boost {
    /// A ratio from 0 to 1. It falls while the ship boosts.
    #[prost(float, tag = "3")]
    pub(super) capacity: f32,
}

/// Field 6
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Player {
    #[prost(message, optional, tag = "1")]
    pub(super) vitals: Option<Vitals>,
    #[prost(message, optional, tag = "2")]
    pub(super) status: Option<PlayerStatus>,
    #[prost(message, optional, tag = "3")]
    pub(super) surroundings: Option<Surroundings>,
}

/// Field 6.1
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Vitals {
    #[prost(message, optional, tag = "1")]
    pub(super) health: Option<Stat>,
    #[prost(message, optional, tag = "2")]
    pub(super) oxygen: Option<Stat>,
    #[prost(message, optional, tag = "3")]
    pub(super) hunger: Option<Stat>,
    #[prost(message, optional, tag = "4")]
    pub(super) thirst: Option<Stat>,
    #[prost(message, optional, tag = "5")]
    pub(super) body_temperature: Option<BodyTemperature>,
    #[prost(float, tag = "7")]
    pub(super) heart_rate: f32,
    #[prost(float, tag = "8")]
    pub(super) gravity: f32,
    #[prost(float, tag = "9")]
    pub(super) pressure: f32,
}

/// A value with its maximum, for example the health
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Stat {
    #[prost(float, tag = "1")]
    pub(super) current: f32,
    #[prost(float, tag = "2")]
    pub(super) maximum: f32,
}

/// Field 6.1.5. Field 2 (always 100) has no known meaning.
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct BodyTemperature {
    /// In °C
    #[prost(float, tag = "1")]
    pub(super) current: f32,
}

/// Field 6.2
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct PlayerStatus {
    /// 1 on foot, 3 seated
    #[prost(int32, tag = "1")]
    pub(super) locomotion: i32,
    /// 1 in the pilot seat of a powered ship
    #[prost(int32, tag = "2")]
    pub(super) crew_role: i32,
    /// With the entity id of the game, for example
    /// `AEGS_Tiburon_SeatDashboard_Pilot_942389233278`
    #[prost(string, tag = "3")]
    pub(super) seat_name: String,
    /// In aUEC
    #[prost(int64, tag = "4")]
    pub(super) wallet_balance: i64,
}

/// Field 6.3
#[derive(Clone, PartialEq, prost::Message)]
pub(super) struct Surroundings {
    /// In °C
    #[prost(float, tag = "1")]
    pub(super) outside_temperature: f32,
    /// Absent outside the breathable air
    #[prost(bool, tag = "3")]
    pub(super) has_breathable_air: bool,
}
