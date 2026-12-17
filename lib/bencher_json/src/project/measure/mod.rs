use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use bencher_valid::{DateTime, NameId, ResourceId, ResourceName};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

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
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

// A top-level, untagged enum, for the reasons given at `JsonUpdateProject`:
// it tells a missing `better` key from a `better` key with the value of `null`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum JsonUpdateMeasure {
    Patch(JsonMeasurePatch),
    Null(JsonMeasurePatchNull),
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
    pub archived: Option<bool>,
}

impl<'de> Deserialize<'de> for JsonUpdateMeasure {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        const NAME_FIELD: &str = "name";
        const SLUG_FIELD: &str = "slug";
        const UNITS_FIELD: &str = "units";
        const BETTER_FIELD: &str = "better";
        const ARCHIVED_FIELD: &str = "archived";
        const FIELDS: &[&str] = &[
            NAME_FIELD,
            SLUG_FIELD,
            UNITS_FIELD,
            BETTER_FIELD,
            ARCHIVED_FIELD,
        ];

        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "snake_case")]
        enum Field {
            Name,
            Slug,
            Units,
            Better,
            Archived,
            #[serde(other)]
            Other,
        }

        struct UpdateMeasureVisitor;

        impl<'de> Visitor<'de> for UpdateMeasureVisitor {
            type Value = JsonUpdateMeasure;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("JsonUpdateMeasure")
            }

            fn visit_map<V>(self, mut map: V) -> Result<Self::Value, V::Error>
            where
                V: de::MapAccess<'de>,
            {
                // A `null` for any field but `better` means no change, as it did before a
                // measure had a direction.
                let mut name: Option<Option<ResourceName>> = None;
                let mut slug: Option<Option<MeasureSlug>> = None;
                let mut units: Option<Option<ResourceName>> = None;
                let mut better: Option<Option<MeasureBetter>> = None;
                let mut archived: Option<Option<bool>> = None;

                while let Some(key) = map.next_key()? {
                    match key {
                        Field::Name => {
                            if name.is_some() {
                                return Err(de::Error::duplicate_field(NAME_FIELD));
                            }
                            name = Some(map.next_value()?);
                        },
                        Field::Slug => {
                            if slug.is_some() {
                                return Err(de::Error::duplicate_field(SLUG_FIELD));
                            }
                            slug = Some(map.next_value()?);
                        },
                        Field::Units => {
                            if units.is_some() {
                                return Err(de::Error::duplicate_field(UNITS_FIELD));
                            }
                            units = Some(map.next_value()?);
                        },
                        Field::Better => {
                            if better.is_some() {
                                return Err(de::Error::duplicate_field(BETTER_FIELD));
                            }
                            better = Some(map.next_value()?);
                        },
                        Field::Archived => {
                            if archived.is_some() {
                                return Err(de::Error::duplicate_field(ARCHIVED_FIELD));
                            }
                            archived = Some(map.next_value()?);
                        },
                        Field::Other => {
                            map.next_value::<de::IgnoredAny>()?;
                        },
                    }
                }
                let name = name.flatten();
                let slug = slug.flatten();
                let units = units.flatten();
                let archived = archived.flatten();

                Ok(if let Some(None) = better {
                    Self::Value::Null(JsonMeasurePatchNull {
                        name,
                        slug,
                        units,
                        better: (),
                        archived,
                    })
                } else {
                    Self::Value::Patch(JsonMeasurePatch {
                        name,
                        slug,
                        units,
                        better: better.flatten(),
                        archived,
                    })
                })
            }
        }

        deserializer.deserialize_struct("JsonUpdateMeasure", FIELDS, UpdateMeasureVisitor)
    }
}

impl JsonUpdateMeasure {
    pub fn is_rename(&self) -> bool {
        let (name, slug) = match self {
            Self::Patch(patch) => (&patch.name, &patch.slug),
            Self::Null(patch_null) => (&patch_null.name, &patch_null.slug),
        };
        name.is_some() || slug.is_some()
    }
}

#[cfg(test)]
mod tests {
    use bencher_valid::ResourceName;

    use super::{JsonUpdateMeasure, MeasureBetter, MeasureSlug};

    #[expect(
        clippy::option_option,
        reason = "None = not specified, Some(None) = explicitly unset"
    )]
    fn better(json: &str) -> Option<Option<MeasureBetter>> {
        match serde_json::from_str(json).unwrap() {
            JsonUpdateMeasure::Patch(patch) => patch.better.map(Some),
            JsonUpdateMeasure::Null(_) => Some(None),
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
            };
            assert_eq!(new, old, "{json}");
        }
        for json in [r#"{"name": "a", "name": "b"}"#, r#"{"archived": "yes"}"#] {
            serde_json::from_str::<OldUpdate>(json).unwrap_err();
            serde_json::from_str::<JsonUpdateMeasure>(json).unwrap_err();
        }
    }
}
