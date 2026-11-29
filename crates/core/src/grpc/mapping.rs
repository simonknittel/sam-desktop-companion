//! The values of version 1 of `player_vitals`, `ship_status` and
//! `wallet_balance` from one frame (see the field map in
//! `docs/remote-control-program/grpc-interface.md` of SAM). Each number is
//! the exact value of the 32-bit float of the frame.

use super::telemetry::{Player, Stat, TelemetryFrame, Vehicle};
use crate::protocol::{
    PlayerVitalsValue, ShipStatusValue, StatValue, StateValue, VehicleStatus, WalletBalanceValue,
};

/// The game gives the largest float value (`FLT_MAX`, 3.4e38) as the
/// altitude above the ground in space, where it has no ground
const NO_GROUND_ALTITUDE: f32 = 1e30;

/// The values in the order of `StateCapabilityId::ALL`. A frame without the
/// part of the player gives no values: each recording has it, and the
/// defaults would give a health of 0.
pub(super) fn map_frame(frame: &TelemetryFrame) -> Vec<StateValue> {
    let Some(player) = &frame.player else {
        return Vec::new();
    };

    vec![
        StateValue::PlayerVitals(map_player_vitals(player)),
        StateValue::ShipStatus(ShipStatusValue {
            vehicle: frame.vehicle.as_ref().map(map_vehicle),
        }),
        StateValue::WalletBalance(WalletBalanceValue {
            balance: player
                .status
                .as_ref()
                .map_or(0, |status| status.wallet_balance),
        }),
    ]
}

fn map_stat(stat: Option<&Stat>) -> StatValue {
    stat.map_or(
        StatValue {
            current: 0.0,
            maximum: 0.0,
        },
        |stat| StatValue {
            current: f64::from(stat.current),
            maximum: f64::from(stat.maximum),
        },
    )
}

/// The game adds the entity id to the seat, for example
/// `AEGS_Tiburon_SeatDashboard_Pilot_942389233278`
fn without_entity_id(name: &str) -> &str {
    match name.rsplit_once('_') {
        Some((base, entity_id))
            if !entity_id.is_empty() && entity_id.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            base
        }
        _ => name,
    }
}

fn map_player_vitals(player: &Player) -> PlayerVitalsValue {
    let vitals = player.vitals.clone().unwrap_or_default();
    let status = player.status.clone().unwrap_or_default();
    let surroundings = player.surroundings.clone().unwrap_or_default();
    let seat_name = without_entity_id(&status.seat_name);

    PlayerVitalsValue {
        health: map_stat(vitals.health.as_ref()),
        oxygen: map_stat(vitals.oxygen.as_ref()),
        hunger: map_stat(vitals.hunger.as_ref()),
        thirst: map_stat(vitals.thirst.as_ref()),
        body_temperature: vitals
            .body_temperature
            .map_or(0.0, |temperature| f64::from(temperature.current)),
        heart_rate: f64::from(vitals.heart_rate),
        gravity: f64::from(vitals.gravity),
        pressure: f64::from(vitals.pressure),
        locomotion: status.locomotion,
        crew_role: status.crew_role,
        seat_name: (!seat_name.is_empty()).then(|| seat_name.to_owned()),
        outside_temperature: f64::from(surroundings.outside_temperature),
        has_breathable_air: surroundings.has_breathable_air,
    }
}

fn map_vehicle(vehicle: &Vehicle) -> VehicleStatus {
    let details = vehicle.details.clone().unwrap_or_default();
    let instruments = details
        .flight
        .and_then(|flight| flight.instruments)
        .unwrap_or_default();

    VehicleStatus {
        class_name: details.class_name,
        speed: f64::from(instruments.speed),
        hydrogen_fuel: f64::from(instruments.hydrogen_fuel),
        boost_capacity: instruments
            .boost
            .map_or(0.0, |boost| f64::from(boost.capacity)),
        g_load: instruments
            .g_load
            .map_or(0.0, |g_load| f64::from(g_load.current)),
        altitude_above_ground: (instruments.altitude_above_ground < NO_GROUND_ALTITUDE)
            .then_some(f64::from(instruments.altitude_above_ground)),
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use prost::Message as _;
    use serde::Deserialize;
    use serde_json::Value;

    use super::*;
    use crate::test_support::with_float_numbers;

    const GRPC_FRAME_CASES: &str =
        include_str!("../../../../shared/fixtures/grpc-frames/cases.json");

    #[derive(Deserialize)]
    struct Cases {
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        description: String,
        frame: String,
        expected: Value,
    }

    /// The recorded frames of the shared test data of SAM
    #[test]
    fn maps_the_recorded_frames_to_the_values_of_the_capabilities() {
        let cases: Cases = serde_json::from_str(GRPC_FRAME_CASES).unwrap();
        assert!(!cases.cases.is_empty());

        for case in cases.cases {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&case.frame)
                .unwrap();
            let frame = TelemetryFrame::decode(bytes.as_slice()).unwrap();
            let values = map_frame(&frame);

            let capability_ids: Vec<&str> = values
                .iter()
                .map(|value| value.capability_id().as_str())
                .collect();
            assert_eq!(
                capability_ids,
                ["player_vitals", "ship_status", "wallet_balance"],
                "{}",
                case.description
            );
            for value in values {
                let capability_id = value.capability_id().as_str();
                assert_eq!(
                    value.field_out_of_range(),
                    None,
                    "{}: {capability_id}",
                    case.description
                );
                assert_eq!(
                    with_float_numbers(serde_json::to_value(&value).unwrap()),
                    with_float_numbers(case.expected[capability_id].clone()),
                    "{}: {capability_id}",
                    case.description
                );
            }
        }
    }

    /// An empty frame, for example from a build that moved the player
    #[test]
    fn gives_no_values_without_the_part_of_the_player() {
        assert_eq!(map_frame(&TelemetryFrame::default()), Vec::new());
    }
}
