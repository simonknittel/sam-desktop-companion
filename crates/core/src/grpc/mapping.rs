//! The values of `player_vitals`, `ship_status` and `wallet_balance` from one
//! frame, in the versions of the catalog (see the field map in
//! `docs/remote-control-program/grpc-interface.md` of SAM). Each number is
//! the exact value of the 32-bit float of the frame.

use super::telemetry::{Player, Stat, TelemetryFrame, Vehicle, Vitals, Weapons};
use crate::protocol::{
    CountermeasureCounts, PlayerVitalsValue, ShipStatusValue, StatValue, StateValue, VehiclePower,
    VehicleStatus, WalletBalanceValue,
};

/// The game gives the largest float value (`FLT_MAX`, 3.4e38) as the
/// altitude above the ground in space, where it has no ground
const NO_GROUND_ALTITUDE: f32 = 1e30;

/// The value of a flag of the game that is on
const FLAG_ON: i32 = 1;

/// The crew role of the pilot seat (6.2.2)
const PILOT_CREW_ROLE: i32 = 1;

/// The types of the countermeasures (4.5.1)
const DECOY_TYPE: i32 = 1;
const NOISE_TYPE: i32 = 2;

/// The values in the order of `StateCapabilityId::ALL`. Each recording has
/// all parts of the player. A part that is absent gives no value, because
/// its defaults would give a health of 0 or a balance of 0:
///
/// - Without the part of the player: no value.
/// - Without the vitals, or with a maximum health of 0: no `player_vitals`.
/// - Without the status of the player: no `wallet_balance`.
pub(super) fn map_frame(frame: &TelemetryFrame) -> Vec<StateValue> {
    let Some(player) = &frame.player else {
        return Vec::new();
    };

    let mut values = Vec::new();
    let vitals = player.vitals.as_ref().filter(|vitals| {
        vitals
            .health
            .as_ref()
            .is_some_and(|health| health.maximum > 0.0)
    });
    if let Some(vitals) = vitals {
        values.push(StateValue::PlayerVitals(map_player_vitals(player, vitals)));
    }
    let crew_role = player.status.as_ref().map_or(0, |status| status.crew_role);
    values.push(StateValue::ShipStatus(ShipStatusValue {
        vehicle: frame
            .vehicle
            .as_ref()
            .map(|vehicle| map_vehicle(vehicle, frame.weapons.as_ref(), crew_role)),
    }));
    if let Some(status) = &player.status {
        values.push(StateValue::WalletBalance(WalletBalanceValue {
            balance: status.wallet_balance,
        }));
    }
    values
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

fn map_player_vitals(player: &Player, vitals: &Vitals) -> PlayerVitalsValue {
    let status = player.status.clone().unwrap_or_default();
    let surroundings = player.surroundings.clone().unwrap_or_default();

    PlayerVitalsValue {
        health: map_stat(vitals.health.as_ref()),
        oxygen: map_stat(vitals.oxygen.as_ref()),
        hunger: map_stat(vitals.hunger.as_ref()),
        thirst: map_stat(vitals.thirst.as_ref()),
        body_temperature: vitals
            .body_temperature
            .as_ref()
            .map_or(0.0, |temperature| f64::from(temperature.current)),
        heart_rate: f64::from(vitals.heart_rate),
        gravity: f64::from(vitals.gravity),
        pressure: f64::from(vitals.pressure),
        locomotion: status.locomotion,
        crew_role: status.crew_role,
        seat_name: (!status.seat_name.is_empty()).then_some(status.seat_name),
        outside_temperature: f64::from(surroundings.outside_temperature),
        has_breathable_air: surroundings.has_breathable_air,
    }
}

/// Only the pilot seat has the counts. In a different seat, the game gives
/// the types without a count, which is the same as 0: thus no counts.
fn map_countermeasures(weapons: Option<&Weapons>, crew_role: i32) -> Option<CountermeasureCounts> {
    if crew_role != PILOT_CREW_ROLE {
        return None;
    }
    let mut counts = CountermeasureCounts {
        decoys: 0,
        noise: 0,
    };
    for countermeasure in &weapons?.countermeasures {
        match countermeasure.kind {
            DECOY_TYPE => counts.decoys = countermeasure.count,
            NOISE_TYPE => counts.noise = countermeasure.count,
            _ => {}
        }
    }
    Some(counts)
}

fn map_vehicle(vehicle: &Vehicle, weapons: Option<&Weapons>, crew_role: i32) -> VehicleStatus {
    let details = vehicle.details.clone().unwrap_or_default();
    let flight = details.flight.unwrap_or_default();
    let instruments = flight.instruments.unwrap_or_default();
    let is_coupled = flight
        .settings
        .and_then(|settings| settings.coupling)
        .is_some_and(|coupling| coupling.is_coupled == FLAG_ON);
    let power = details.power.unwrap_or_default();

    VehicleStatus {
        name: details.name,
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
        countermeasures: map_countermeasures(weapons, crew_role),
        power: VehiclePower {
            main: power.main == FLAG_ON,
            thrusters: power.thrusters == FLAG_ON,
            weapons: power.weapons == FLAG_ON,
            // Both fields are off with the shields off
            shields: power.shields == FLAG_ON && power.shields_second == FLAG_ON,
        },
        has_lights_on: details.lights == FLAG_ON,
        is_decoupled: !is_coupled,
        master_mode_lamp: details.lamps.map_or(0, |lamps| lamps.master_mode),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use base64::Engine as _;
    use prost::Message as _;
    use serde::Deserialize;
    use serde_json::Value;

    use super::*;
    use crate::grpc::telemetry::PlayerStatus;
    use crate::protocol::{ConnectorId, SharedDefinitions, StateCapabilityId};
    use crate::test_support::with_float_numbers;

    const GRPC_FRAME_CASES: &str =
        include_str!("../../../../shared/fixtures/grpc-frames/cases.json");

    #[derive(Deserialize)]
    struct Cases {
        connector_version: u32,
        capability_versions: BTreeMap<String, u32>,
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        description: String,
        frame: String,
        expected: Value,
    }

    impl Case {
        fn decode(&self) -> TelemetryFrame {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&self.frame)
                .unwrap();
            TelemetryFrame::decode(bytes.as_slice()).unwrap()
        }
    }

    /// The recorded frames of the shared test data of SAM. The runtime sends
    /// the values with the versions of the catalog, thus the expected values
    /// must have these versions.
    #[test]
    fn maps_the_recorded_frames_to_the_values_of_the_capabilities() {
        let cases: Cases = serde_json::from_str(GRPC_FRAME_CASES).unwrap();
        assert!(!cases.cases.is_empty());

        let definitions = SharedDefinitions::load().unwrap();
        assert_eq!(
            cases.connector_version,
            definitions.connector(ConnectorId::Grpc).version
        );
        let catalog_versions: BTreeMap<String, u32> = StateCapabilityId::ALL
            .iter()
            .map(|capability_id| {
                (
                    capability_id.as_str().to_owned(),
                    definitions
                        .capability(capability_id.capability_id())
                        .version,
                )
            })
            .collect();
        assert_eq!(cases.capability_versions, catalog_versions);

        for case in cases.cases {
            let values = map_frame(&case.decode());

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

    /// The defaults of an absent part would give a health of 0, which the
    /// lineup shows as critical
    #[test]
    fn gives_no_value_for_an_absent_part_of_the_player() {
        assert_eq!(map_frame(&TelemetryFrame::default()), Vec::new());

        let frame = TelemetryFrame {
            vehicle: None,
            weapons: None,
            player: Some(Player {
                vitals: None,
                status: Some(PlayerStatus::default()),
                surroundings: None,
            }),
        };
        let capability_ids: Vec<&str> = map_frame(&frame)
            .iter()
            .map(|value| value.capability_id().as_str())
            .collect();
        assert_eq!(capability_ids, ["ship_status", "wallet_balance"]);
    }

    /// `gameTextSchema` of `stateValues.ts`: 1 to 128 UTF-16 code units. A
    /// character outside the Basic Multilingual Plane is 2 code units.
    #[test]
    fn refuses_a_name_outside_the_limits_of_the_schema() {
        let cases: Cases = serde_json::from_str(GRPC_FRAME_CASES).unwrap();
        let frame = cases
            .cases
            .iter()
            .find(|case| {
                case.description
                    == "Seated as the pilot of a powered Aegis Tiburon, landed in the hangar"
            })
            .unwrap()
            .decode();
        let values = map_frame(&frame);
        let [
            StateValue::PlayerVitals(player_vitals),
            StateValue::ShipStatus(ShipStatusValue {
                vehicle: Some(vehicle),
            }),
            StateValue::WalletBalance(_),
        ] = values.as_slice()
        else {
            panic!("the values of the pilot seat");
        };
        let with_vehicle = |vehicle| {
            StateValue::ShipStatus(ShipStatusValue {
                vehicle: Some(vehicle),
            })
        };

        let rocket = "\u{1F680}";
        for (name, is_valid) in [
            (String::new(), false),
            ("A".repeat(128), true),
            ("A".repeat(129), false),
            (rocket.repeat(64), true),
            (rocket.repeat(65), false),
        ] {
            let refused = |field: &'static str| (!is_valid).then_some(field);
            let length = name.encode_utf16().count();

            let value = StateValue::PlayerVitals(PlayerVitalsValue {
                seat_name: Some(name.clone()),
                ..player_vitals.clone()
            });
            assert_eq!(value.field_out_of_range(), refused("seat_name"), "{length}");
            let value = with_vehicle(VehicleStatus {
                name: name.clone(),
                ..vehicle.clone()
            });
            assert_eq!(
                value.field_out_of_range(),
                refused("vehicle.name"),
                "{length}"
            );
            let value = with_vehicle(VehicleStatus {
                class_name: name.clone(),
                ..vehicle.clone()
            });
            assert_eq!(
                value.field_out_of_range(),
                refused("vehicle.class_name"),
                "{length}"
            );
        }
    }
}
