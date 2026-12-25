use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use bencher_valid::{DateTime, NameId, ResourceId, ResourceName, Scale};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ProjectUuid;

pub mod built_in;

#[expect(clippy::expect_used, reason = "infallible parse of known value")]
pub static DEFAULT_UNIT: LazyLock<ResourceName> = LazyLock::new(|| {
    "Measure (units)"
        .parse()
        .expect("Failed to parse measure units.")
});

crate::typed_uuid::typed_uuid!(MeasureUuid);
crate::typed_slug::typed_slug!(MeasureSlug, ResourceName);

/// An measure UUID or slug.
#[typeshare::typeshare]
pub type MeasureResourceId = ResourceId<MeasureUuid, MeasureSlug>;

/// A measure UUID, slug, or name.
#[typeshare::typeshare]
pub type MeasureNameId = NameId<MeasureUuid, MeasureSlug, ResourceName>;

/// Which direction of a measure's values is better.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum MeasureBetter {
    /// A lower value is better, as for a latency.
    Lower = LOWER_INT,
    /// A higher value is better, as for a throughput.
    Higher = HIGHER_INT,
}

const LOWER_INT: i32 = 0;
const HIGHER_INT: i32 = 1;

const LOWER_STR: &str = "lower";
const HIGHER_STR: &str = "higher";

impl fmt::Display for MeasureBetter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lower => LOWER_STR,
            Self::Higher => HIGHER_STR,
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Invalid measure better value: {0} (expected `{LOWER_STR}` or `{HIGHER_STR}`)")]
pub struct ParseMeasureBetterError(String);

impl FromStr for MeasureBetter {
    type Err = ParseMeasureBetterError;

    fn from_str(better: &str) -> Result<Self, Self::Err> {
        match better {
            LOWER_STR => Ok(Self::Lower),
            HIGHER_STR => Ok(Self::Higher),
            _ => Err(ParseMeasureBetterError(better.to_owned())),
        }
    }
}

#[cfg(feature = "db")]
mod measure_better {
    use super::{HIGHER_INT, LOWER_INT, MeasureBetter};

    #[derive(Debug, thiserror::Error)]
    pub enum MeasureBetterError {
        #[error("Invalid measure better value: {0}")]
        Invalid(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for MeasureBetter
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Lower => LOWER_INT.to_sql(out),
                Self::Higher => HIGHER_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for MeasureBetter
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                LOWER_INT => Ok(Self::Lower),
                HIGHER_INT => Ok(Self::Higher),
                value => Err(Box::new(MeasureBetterError::Invalid(value))),
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewMeasure {
    /// The name of the measure.
    /// Maximum length is 64 characters.
    pub name: ResourceName,
    /// The preferred slug for the measure.
    /// If not provided, the slug will be generated from the name.
    /// If the provided or generated slug is already in use, a unique slug will be generated.
    /// Maximum length is 64 characters.
    pub slug: Option<MeasureSlug>,
    /// The units of measure.
    /// Maximum length is 64 characters.
    pub units: ResourceName,
    /// Which direction of the measure's values is better.
    /// If not provided, the direction is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub better: Option<MeasureBetter>,
    /// The units the measure's values print in besides its own.
    /// If not provided, the measure takes the default for its units, and `[]` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
}

impl JsonNewMeasure {
    pub fn generic_unit() -> ResourceName {
        DEFAULT_UNIT.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasures(pub Vec<JsonMeasure>);

crate::from_vec!(JsonMeasures[JsonMeasure]);

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasure {
    pub uuid: MeasureUuid,
    pub project: ProjectUuid,
    pub name: ResourceName,
    pub slug: MeasureSlug,
    pub units: ResourceName,
    /// Which direction of the measure's values is better, or `null` when it is unknown.
    #[serde(default)]
    pub better: Option<MeasureBetter>,
    /// The units the measure's values print in besides its own, or `[]` when there are none.
    /// An older server sends no scale, which reads as the default for the units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

// A top-level, untagged enum, for the reasons given at `JsonUpdateProject`:
// it tells a missing `better` or `scale` key from one with the value of `null`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum JsonUpdateMeasure {
    Patch(JsonMeasurePatch),
    Null(JsonMeasurePatchNull),
    ScaleNull(JsonMeasurePatchScaleNull),
    BothNull(JsonMeasurePatchBothNull),
}

#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasurePatch {
    /// The new name of the measure.
    /// Maximum length is 64 characters.
    pub name: Option<ResourceName>,
    /// The preferred new slug for the measure.
    /// Maximum length is 64 characters.
    pub slug: Option<MeasureSlug>,
    /// The new units of measure.
    /// Maximum length is 64 characters.
    pub units: Option<ResourceName>,
    /// Which direction of the measure's values is better.
    /// Set to `null` to make the direction unknown.
    pub better: Option<MeasureBetter>,
    /// The units the measure's values print in besides its own, and `[]` for none.
    /// Set to `null` for the default of its units, which new units take when this is not set.
    pub scale: Option<Scale>,
    /// Set whether the measure is archived.
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasurePatchNull {
    pub name: Option<ResourceName>,
    pub slug: Option<MeasureSlug>,
    pub units: Option<ResourceName>,
    pub better: (),
    pub scale: Option<Scale>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasurePatchScaleNull {
    pub name: Option<ResourceName>,
    pub slug: Option<MeasureSlug>,
    pub units: Option<ResourceName>,
    pub better: Option<MeasureBetter>,
    pub scale: (),
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMeasurePatchBothNull {
    pub name: Option<ResourceName>,
    pub slug: Option<MeasureSlug>,
    pub units: Option<ResourceName>,
    pub better: (),
    pub scale: (),
    pub archived: Option<bool>,
}

impl<'de> Deserialize<'de> for JsonUpdateMeasure {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // A `null` for any field but `better` and `scale` means no change, as it did before a
        // measure had either.
        #[derive(Deserialize)]
        #[serde(rename = "JsonUpdateMeasure")]
        struct Fields {
            name: Option<ResourceName>,
            slug: Option<MeasureSlug>,
            units: Option<ResourceName>,
            #[serde(default)]
            better: Nullable<MeasureBetter>,
            #[serde(default)]
            scale: Nullable<Scale>,
            archived: Option<bool>,
        }

        let Fields {
            name,
            slug,
            units,
            better,
            scale,
            archived,
        } = Fields::deserialize(deserializer)?;
        Ok(match (better, scale) {
            (Nullable::Null, Nullable::Null) => Self::BothNull(JsonMeasurePatchBothNull {
                name,
                slug,
                units,
                better: (),
                scale: (),
                archived,
            }),
            (Nullable::Null, scale) => Self::Null(JsonMeasurePatchNull {
                name,
                slug,
                units,
                better: (),
                scale: scale.value(),
                archived,
            }),
            (better, Nullable::Null) => Self::ScaleNull(JsonMeasurePatchScaleNull {
                name,
                slug,
                units,
                better: better.value(),
                scale: (),
                archived,
            }),
            (better, scale) => Self::Patch(JsonMeasurePatch {
                name,
                slug,
                units,
                better: better.value(),
                scale: scale.value(),
                archived,
            }),
        })
    }
}

/// A field of an update that tells a missing key from a `null`.
#[derive(Default)]
enum Nullable<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<'de, T> Deserialize<'de> for Nullable<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::deserialize(deserializer).map(|value| value.map_or(Self::Null, Self::Value))
    }
}

impl<T> Nullable<T> {
    fn value(self) -> Option<T> {
        if let Self::Value(value) = self {
            Some(value)
        } else {
            None
        }
    }
}

impl JsonUpdateMeasure {
    pub fn is_rename(&self) -> bool {
        let (name, slug) = match self {
            Self::Patch(patch) => (&patch.name, &patch.slug),
            Self::Null(patch_null) => (&patch_null.name, &patch_null.slug),
            Self::ScaleNull(patch_null) => (&patch_null.name, &patch_null.slug),
            Self::BothNull(patch_null) => (&patch_null.name, &patch_null.slug),
        };
        name.is_some() || slug.is_some()
    }
}

#[cfg(test)]
mod tests {
    use bencher_valid::ResourceName;
    use serde_json::{Value, json};

    use super::{JsonUpdateMeasure, MeasureBetter, MeasureSlug};

    #[expect(
        clippy::option_option,
        reason = "None = not specified, Some(None) = explicitly unset"
    )]
    fn better(json: &str) -> Option<Option<MeasureBetter>> {
        match serde_json::from_str(json).unwrap() {
            JsonUpdateMeasure::Patch(patch) => patch.better.map(Some),
            JsonUpdateMeasure::ScaleNull(patch) => patch.better.map(Some),
            JsonUpdateMeasure::Null(_) | JsonUpdateMeasure::BothNull(_) => Some(None),
        }
    }

    // Kills an update that reads a `null` direction as no change, which leaves no way to clear it,
    // and one that reads a missing key as a clear.
    #[test]
    fn an_update_tells_a_missing_direction_from_a_cleared_one() {
        assert_eq!(better(r#"{"name": "Latency"}"#), None);
        assert_eq!(
            better(r#"{"better": "lower"}"#),
            Some(Some(MeasureBetter::Lower))
        );
        assert_eq!(
            better(r#"{"better": "higher"}"#),
            Some(Some(MeasureBetter::Higher))
        );
        assert_eq!(better(r#"{"better": null}"#), Some(None));
        serde_json::from_str::<JsonUpdateMeasure>(r#"{"better": "up"}"#).unwrap_err();
        serde_json::from_str::<JsonUpdateMeasure>(r#"{"better": null, "better": "lower"}"#)
            .unwrap_err();
    }

    // Kills a pair of nullable fields that reads one's `null`, value, or absence as another's.
    #[test]
    fn an_update_takes_every_pair_of_direction_and_scale() {
        let steps = json!([{ "factor": 1000.0, "units": "KB" }]);
        for better in [None, Some(Value::Null), Some(json!("lower"))] {
            for scale in [
                None,
                Some(Value::Null),
                Some(json!([])),
                Some(steps.clone()),
            ] {
                let mut sent = json!({ "name": "Size", "archived": true });
                if let Some(better) = &better {
                    sent["better"] = better.clone();
                }
                if let Some(scale) = &scale {
                    sent["scale"] = scale.clone();
                }
                let update = serde_json::from_value::<JsonUpdateMeasure>(sent.clone()).unwrap();
                let nulls = (
                    matches!(
                        update,
                        JsonUpdateMeasure::Null(_) | JsonUpdateMeasure::BothNull(_)
                    ),
                    matches!(
                        update,
                        JsonUpdateMeasure::ScaleNull(_) | JsonUpdateMeasure::BothNull(_)
                    ),
                );
                assert_eq!(
                    nulls,
                    (better == Some(Value::Null), scale == Some(Value::Null)),
                    "{sent}"
                );
                let read = serde_json::to_value(&update).unwrap();
                for key in ["name", "slug", "units", "better", "scale", "archived"] {
                    assert_eq!(
                        read[key],
                        sent.get(key).cloned().unwrap_or_default(),
                        "{key} of {sent}"
                    );
                }
            }
        }
        for json in [
            r#"{"scale": [], "scale": null}"#,
            r#"{"scale": "KB"}"#,
            r#"{"scale": [{"factor": 1, "units": "KB"}]}"#,
        ] {
            serde_json::from_str::<JsonUpdateMeasure>(json).unwrap_err();
        }
    }

    /// The update as it was before a measure had a direction.
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct OldUpdate {
        name: Option<ResourceName>,
        slug: Option<MeasureSlug>,
        units: Option<ResourceName>,
        archived: Option<bool>,
    }

    // Kills an update that refuses a request the update took before directions: a `null` for a
    // field it does not clear, or a key it does not know.
    #[test]
    fn an_update_takes_every_request_it_took_before() {
        for json in [
            "{}",
            r#"{"name": null, "slug": null, "units": null, "archived": null}"#,
            r#"{"name": "Speed", "color": "blue"}"#,
            r#"{"units": "ms", "archived": true, "extra": {"a": [1, null]}}"#,
            r#"{"slug": "speed", "archived": false, "better": "lower"}"#,
            r#"{"name": null, "better": null}"#,
            r#"{"name": "Speed", "scale": null}"#,
            r#"{"units": "ms", "archived": true, "better": null, "scale": null}"#,
        ] {
            let old = serde_json::from_str::<OldUpdate>(json).unwrap();
            let new = match serde_json::from_str::<JsonUpdateMeasure>(json).unwrap() {
                JsonUpdateMeasure::Patch(patch) => OldUpdate {
                    name: patch.name,
                    slug: patch.slug,
                    units: patch.units,
                    archived: patch.archived,
                },
                JsonUpdateMeasure::Null(patch) => OldUpdate {
                    name: patch.name,
                    slug: patch.slug,
                    units: patch.units,
                    archived: patch.archived,
                },
                JsonUpdateMeasure::ScaleNull(patch) => OldUpdate {
                    name: patch.name,
                    slug: patch.slug,
                    units: patch.units,
                    archived: patch.archived,
                },
                JsonUpdateMeasure::BothNull(patch) => OldUpdate {
                    name: patch.name,
                    slug: patch.slug,
                    units: patch.units,
                    archived: patch.archived,
                },
            };
            assert_eq!(new, old, "{json}");
        }
        for json in [r#"{"name": "a", "name": "b"}"#, r#"{"archived": "yes"}"#] {
            serde_json::from_str::<OldUpdate>(json).unwrap_err();
            serde_json::from_str::<JsonUpdateMeasure>(json).unwrap_err();
        }
    }
}
