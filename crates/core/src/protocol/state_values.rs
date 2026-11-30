//! The values of the states and the content of `state_values` (protocol
//! version 3), from `stateValues.ts` of SAM. The ranges are copies of the
//! Zod schemas, because the shared definitions have them only in the JSON
//! Schema. A test compares them.

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use super::enums::{ConnectorId, StateCapabilityId};
use super::values::{IsoDateTime, utf16_length};

/// An inclusive range of a number of the schema
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NumberRange {
    pub(crate) minimum: f64,
    pub(crate) maximum: f64,
}

impl NumberRange {
    const fn new(minimum: f64, maximum: f64) -> Self {
        Self { minimum, maximum }
    }

    /// False for NaN
    fn contains(self, value: f64) -> bool {
        value >= self.minimum && value <= self.maximum
    }
}

const STAT_RANGE: NumberRange = NumberRange::new(0.0, 100_000.0);
const BODY_TEMPERATURE_RANGE: NumberRange = NumberRange::new(-1_000.0, 1_000.0);
/// The heart rate, the gravity and the pressure
const VITAL_RANGE: NumberRange = NumberRange::new(0.0, 1_000.0);
/// A raw enum value of the game
const GAME_ENUM_RANGE: NumberRange = NumberRange::new(0.0, 1_000.0);
const OUTSIDE_TEMPERATURE_RANGE: NumberRange = NumberRange::new(-1_000.0, 100_000.0);
/// The speed and the altitude above the ground
const DISTANCE_RANGE: NumberRange = NumberRange::new(0.0, 1_000_000_000.0);
const RATIO_RANGE: NumberRange = NumberRange::new(0.0, 1.0);
const G_LOAD_RANGE: NumberRange = NumberRange::new(0.0, 100_000.0);
/// The recordings show 50 decoys and 24 noise
const COUNTERMEASURE_COUNT_RANGE: NumberRange = NumberRange::new(0.0, 10_000.0);
/// `z.int()` gives the safe integers of JavaScript: 2^53 - 1
const BALANCE_RANGE: NumberRange = NumberRange::new(0.0, 9_007_199_254_740_991.0);

/// A text of the game, for example a class name, in UTF-16 code units
pub(crate) const MAXIMUM_GAME_TEXT_LENGTH: usize = 128;

/// A number of a value with the range of its schema. The name is the path
/// of the field in the value, for example `health.current`. `read` gives
/// None for null, which only a nullable field has.
pub(crate) struct NumberField<Value> {
    pub(crate) name: &'static str,
    pub(crate) read: fn(&Value) -> Option<f64>,
    pub(crate) range: NumberRange,
}

/// A value with its maximum, for example the health (99.85 of 100)
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct StatValue {
    pub current: f64,
    pub maximum: f64,
}

/// `player_vitals`: the vitals, the seat and the surroundings of the player
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlayerVitalsValue {
    pub health: StatValue,
    pub oxygen: StatValue,
    /// 100 is full
    pub hunger: StatValue,
    /// 100 is full
    pub thirst: StatValue,
    /// In °C
    pub body_temperature: f64,
    pub heart_rate: f64,
    pub gravity: f64,
    pub pressure: f64,
    /// A raw value of the game: 1 on foot, 3 seated
    pub locomotion: i32,
    /// A raw value of the game: 1 in the pilot seat of a powered ship
    pub crew_role: i32,
    /// With the entity id of the game, for example
    /// `AEGS_Tiburon_SeatDashboard_Pilot_942389233278`. None without a seat.
    pub seat_name: Option<String>,
    /// In °C
    pub outside_temperature: f64,
    pub has_breathable_air: bool,
}

pub(crate) const PLAYER_VITALS_NUMBERS: &[NumberField<PlayerVitalsValue>] = &[
    NumberField {
        name: "health.current",
        read: |value| Some(value.health.current),
        range: STAT_RANGE,
    },
    NumberField {
        name: "health.maximum",
        read: |value| Some(value.health.maximum),
        range: STAT_RANGE,
    },
    NumberField {
        name: "oxygen.current",
        read: |value| Some(value.oxygen.current),
        range: STAT_RANGE,
    },
    NumberField {
        name: "oxygen.maximum",
        read: |value| Some(value.oxygen.maximum),
        range: STAT_RANGE,
    },
    NumberField {
        name: "hunger.current",
        read: |value| Some(value.hunger.current),
        range: STAT_RANGE,
    },
    NumberField {
        name: "hunger.maximum",
        read: |value| Some(value.hunger.maximum),
        range: STAT_RANGE,
    },
    NumberField {
        name: "thirst.current",
        read: |value| Some(value.thirst.current),
        range: STAT_RANGE,
    },
    NumberField {
        name: "thirst.maximum",
        read: |value| Some(value.thirst.maximum),
        range: STAT_RANGE,
    },
    NumberField {
        name: "body_temperature",
        read: |value| Some(value.body_temperature),
        range: BODY_TEMPERATURE_RANGE,
    },
    NumberField {
        name: "heart_rate",
        read: |value| Some(value.heart_rate),
        range: VITAL_RANGE,
    },
    NumberField {
        name: "gravity",
        read: |value| Some(value.gravity),
        range: VITAL_RANGE,
    },
    NumberField {
        name: "pressure",
        read: |value| Some(value.pressure),
        range: VITAL_RANGE,
    },
    NumberField {
        name: "locomotion",
        read: |value| Some(f64::from(value.locomotion)),
        range: GAME_ENUM_RANGE,
    },
    NumberField {
        name: "crew_role",
        read: |value| Some(f64::from(value.crew_role)),
        range: GAME_ENUM_RANGE,
    },
    NumberField {
        name: "outside_temperature",
        read: |value| Some(value.outside_temperature),
        range: OUTSIDE_TEMPERATURE_RANGE,
    },
];

/// The powered vehicle in which the player sits
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VehicleStatus {
    /// With the entity id of the game, for example `AEGS_Tiburon_942389233209`
    pub name: String,
    /// For example `AEGS_Tiburon`
    pub class_name: String,
    /// In m/s
    pub speed: f64,
    /// A ratio from 0 to 1
    pub hydrogen_fuel: f64,
    /// A ratio from 0 to 1
    pub boost_capacity: f64,
    pub g_load: f64,
    /// In m. None in space, where the game gives no ground.
    pub altitude_above_ground: Option<f64>,
    /// None when the seat of the player does not control them: the game
    /// gives no count in such a seat, for example a turret
    pub countermeasures: Option<CountermeasureCounts>,
    pub power: VehiclePower,
    pub has_lights_on: bool,
    pub is_decoupled: bool,
    /// A raw value of the game: 2 in SCM, 1 in NAV
    pub master_mode_lamp: i32,
}

/// The countermeasures that are left
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CountermeasureCounts {
    pub decoys: i32,
    pub noise: i32,
}

/// The power of the vehicle and of its systems
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct VehiclePower {
    pub main: bool,
    pub thrusters: bool,
    pub weapons: bool,
    pub shields: bool,
}

pub(crate) const VEHICLE_NUMBERS: &[NumberField<VehicleStatus>] = &[
    NumberField {
        name: "vehicle.speed",
        read: |vehicle| Some(vehicle.speed),
        range: DISTANCE_RANGE,
    },
    NumberField {
        name: "vehicle.hydrogen_fuel",
        read: |vehicle| Some(vehicle.hydrogen_fuel),
        range: RATIO_RANGE,
    },
    NumberField {
        name: "vehicle.boost_capacity",
        read: |vehicle| Some(vehicle.boost_capacity),
        range: RATIO_RANGE,
    },
    NumberField {
        name: "vehicle.g_load",
        read: |vehicle| Some(vehicle.g_load),
        range: G_LOAD_RANGE,
    },
    NumberField {
        name: "vehicle.altitude_above_ground",
        read: |vehicle| vehicle.altitude_above_ground,
        range: DISTANCE_RANGE,
    },
    NumberField {
        name: "vehicle.countermeasures.decoys",
        read: |vehicle| {
            vehicle
                .countermeasures
                .map(|countermeasures| f64::from(countermeasures.decoys))
        },
        range: COUNTERMEASURE_COUNT_RANGE,
    },
    NumberField {
        name: "vehicle.countermeasures.noise",
        read: |vehicle| {
            vehicle
                .countermeasures
                .map(|countermeasures| f64::from(countermeasures.noise))
        },
        range: COUNTERMEASURE_COUNT_RANGE,
    },
    NumberField {
        name: "vehicle.master_mode_lamp",
        read: |vehicle| Some(f64::from(vehicle.master_mode_lamp)),
        range: GAME_ENUM_RANGE,
    },
];

/// `ship_status`
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ShipStatusValue {
    /// None when the player sits in no vehicle, or the vehicle has no power
    pub vehicle: Option<VehicleStatus>,
}

/// `wallet_balance`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct WalletBalanceValue {
    /// In aUEC
    pub balance: i64,
}

pub(crate) const WALLET_BALANCE_NUMBERS: &[NumberField<WalletBalanceValue>] = &[NumberField {
    name: "balance",
    // Exact up to 2^53, thus the range check is exact
    read: |value| Some(value.balance as f64),
    range: BALANCE_RANGE,
}];

/// The value of one state capability
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum StateValue {
    PlayerVitals(PlayerVitalsValue),
    ShipStatus(ShipStatusValue),
    WalletBalance(WalletBalanceValue),
}

fn first_number_out_of_range<Value>(
    value: &Value,
    fields: &[NumberField<Value>],
) -> Option<&'static str> {
    fields
        .iter()
        .find(|field| (field.read)(value).is_some_and(|number| !field.range.contains(number)))
        .map(|field| field.name)
}

/// `gameTextSchema` of `stateValues.ts`
fn is_game_text(text: &str) -> bool {
    (1..=MAXIMUM_GAME_TEXT_LENGTH).contains(&utf16_length(text))
}

impl StateValue {
    pub fn capability_id(&self) -> StateCapabilityId {
        match self {
            Self::PlayerVitals(_) => StateCapabilityId::PlayerVitals,
            Self::ShipStatus(_) => StateCapabilityId::ShipStatus,
            Self::WalletBalance(_) => StateCapabilityId::WalletBalance,
        }
    }

    /// The name of the first field that the schema refuses, for example
    /// `heart_rate`. None when the schema accepts the value.
    pub fn field_out_of_range(&self) -> Option<&'static str> {
        match self {
            Self::PlayerVitals(value) => first_number_out_of_range(value, PLAYER_VITALS_NUMBERS)
                .or_else(|| {
                    value
                        .seat_name
                        .as_deref()
                        .is_some_and(|seat_name| !is_game_text(seat_name))
                        .then_some("seat_name")
                }),
            Self::ShipStatus(ShipStatusValue { vehicle }) => vehicle.as_ref().and_then(|vehicle| {
                first_number_out_of_range(vehicle, VEHICLE_NUMBERS)
                    .or_else(|| (!is_game_text(&vehicle.name)).then_some("vehicle.name"))
                    .or_else(|| {
                        (!is_game_text(&vehicle.class_name)).then_some("vehicle.class_name")
                    })
            }),
            Self::WalletBalance(value) => first_number_out_of_range(value, WALLET_BALANCE_NUMBERS),
        }
    }
}

/// One value with its context (principle 13)
#[derive(Clone, Debug, PartialEq)]
pub struct ObservedStateValue {
    pub value: StateValue,
    /// The current version of the capability in the catalog
    pub capability_version: u32,
    /// The time when the connector received the value
    pub observed_at: IsoDateTime,
    /// For example `LIVE`. None when the connector does not know it.
    pub game_environment: Option<String>,
    /// For example `13220821`. None when the connector does not know it.
    pub game_build: Option<String>,
}

impl Serialize for ObservedStateValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(6))?;
        map.serialize_entry("capability_id", &self.value.capability_id())?;
        map.serialize_entry("capability_version", &self.capability_version)?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observed_at", &self.observed_at)?;
        map.serialize_entry("game_environment", &self.game_environment)?;
        map.serialize_entry("game_build", &self.game_build)?;
        map.end()
    }
}

/// The content of `state_values`: the values of one connector, a maximum of
/// one value for each capability
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateValuesContent {
    pub connector_id: ConnectorId,
    pub connector_version: u32,
    pub values: Vec<ObservedStateValue>,
}
