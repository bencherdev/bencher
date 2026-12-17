//! The API reference's groups as JSON: each published operation under its group, in order.

use std::collections::{BTreeMap, BTreeSet};

use bencher_endpoint::{API_GROUPS, LEFT_OUT};
use serde::Serialize;

/// Where the groups are checked in, from the workspace root.
pub const API_GROUPS_JSON_PATH: &str = "services/api/groups.json";
/// The `OpenAPI` spec the groups are read from, from the workspace root.
pub const OPENAPI_JSON_PATH: &str = "services/api/openapi.json";

#[derive(Debug, Serialize)]
pub struct JsonApiGroups {
    pub groups: Vec<JsonApiGroup>,
    pub left_out: Vec<JsonApiLeftOut>,
}

#[derive(Debug, Serialize)]
pub struct JsonApiGroup {
    pub tag: &'static str,
    pub title: &'static str,
    pub operations: Vec<JsonApiOperation>,
}

#[derive(Debug, Serialize)]
pub struct JsonApiLeftOut {
    pub tag: &'static str,
    pub reason: &'static str,
    pub operations: Vec<JsonApiOperation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JsonApiOperation {
    pub operation_id: String,
    pub method: String,
    pub path: String,
    pub summary: Option<String>,
    #[serde(skip)]
    pub tags: Vec<String>,
}

/// Every published operation in `spec`.
pub fn operations(spec: &serde_json::Value) -> anyhow::Result<Vec<JsonApiOperation>> {
    let paths = spec
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("The spec has no paths"))?;
    let mut operations = Vec::new();
    for (path, methods) in paths {
        let methods = methods
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{path} has no operations"))?;
        for (method, operation) in methods {
            let text = |key: &str| {
                operation
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            };
            operations.push(JsonApiOperation {
                operation_id: text("operationId")
                    .ok_or_else(|| anyhow::anyhow!("{method} {path} has no operation ID"))?,
                method: method.to_uppercase(),
                path: path.clone(),
                summary: text("summary"),
                tags: operation
                    .get("tags")
                    .and_then(serde_json::Value::as_array)
                    .map_or_else(Vec::new, |tags| {
                        tags.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    }),
            });
        }
    }
    Ok(operations)
}

fn segments(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split('/').filter(|segment| !segment.is_empty())
}

fn is_parameter(segment: &str) -> bool {
    segment.starts_with('{')
}

/// The name of each resource in the API: each segment right under the version, and each
/// segment that a parameter follows in some path.
pub fn resources(operations: &[JsonApiOperation]) -> BTreeSet<String> {
    let mut resources = BTreeSet::new();
    for operation in operations {
        let segments = segments(&operation.path).collect::<Vec<_>>();
        for (index, segment) in segments.iter().enumerate() {
            let under_version = index == 1;
            let named = segments
                .get(index + 1)
                .is_some_and(|next| is_parameter(next));
            if !is_parameter(segment) && (under_version || named) {
                resources.insert((*segment).to_owned());
            }
        }
    }
    resources
}

/// The group of an operation: the last resource in its path.
pub fn group_of<'a>(path: &'a str, resources: &BTreeSet<String>) -> Option<&'a str> {
    segments(path)
        .rev()
        .find(|segment| !is_parameter(segment) && resources.contains(*segment))
}

/// The path above the last segment that names `group`, which keeps each parent's operations
/// together in its group.
fn parent_of<'a>(path: &'a str, group: &str) -> &'a str {
    path.rfind(&format!("/{group}"))
        .and_then(|index| path.get(..index))
        .unwrap_or_default()
}

/// Where an operation sorts in its group: list, create, view, update, delete, then the rest.
fn rank(operation: &JsonApiOperation, group: &str) -> u8 {
    let mut segments = segments(&operation.path).rev();
    let last = segments.next().unwrap_or_default();
    let collection = last == group;
    let item = is_parameter(last) && segments.next() == Some(group);
    match (operation.method.as_str(), collection, item) {
        ("GET", true, _) => 0,
        ("POST", true, _) => 1,
        ("GET", _, true) => 2,
        ("PUT" | "PATCH", _, true) => 3,
        ("DELETE", _, true) => 4,
        _ => 5,
    }
}

/// Each published operation under its group, and the operations left out.
pub fn api_groups(spec: &serde_json::Value) -> anyhow::Result<JsonApiGroups> {
    let operations = operations(spec)?;
    let resources = resources(&operations);
    let left_out_ids = LEFT_OUT
        .iter()
        .flat_map(|left_out| left_out.operations)
        .collect::<BTreeSet<_>>();
    let mut groups = API_GROUPS
        .iter()
        .map(|group| JsonApiGroup {
            tag: group.tag,
            title: group.title,
            operations: Vec::new(),
        })
        .collect::<Vec<_>>();
    for operation in &operations {
        if left_out_ids.contains(&operation.operation_id.as_str()) {
            continue;
        }
        let group = group_of(&operation.path, &resources)
            .and_then(|tag| groups.iter_mut().find(|group| group.tag == tag))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{} ({} {}) is in no API group and is not left out",
                    operation.operation_id,
                    operation.method,
                    operation.path
                )
            })?;
        anyhow::ensure!(
            operation.tags == [group.tag],
            "{} is tagged {:?}, not its group {}",
            operation.operation_id,
            operation.tags,
            group.tag
        );
        group.operations.push(operation.clone());
    }
    for group in &mut groups {
        anyhow::ensure!(
            !group.operations.is_empty(),
            "{} has no operations",
            group.tag
        );
        // A parent's operations stay together, and the parent with the first list, create,
        // view, update, or delete goes first.
        let mut best = BTreeMap::<String, u8>::new();
        for operation in &group.operations {
            let rank = rank(operation, group.tag);
            best.entry(parent_of(&operation.path, group.tag).to_owned())
                .and_modify(|best| *best = (*best).min(rank))
                .or_insert(rank);
        }
        group.operations.sort_by_cached_key(|operation| {
            let parent = parent_of(&operation.path, group.tag).to_owned();
            (
                best.get(&parent).copied().unwrap_or(u8::MAX),
                parent,
                rank(operation, group.tag),
                operation.path.clone(),
                operation.method.clone(),
            )
        });
    }
    let left_out = LEFT_OUT
        .iter()
        .map(|left_out| {
            let operations = left_out
                .operations
                .iter()
                .map(|id| {
                    let operation = operations
                        .iter()
                        .find(|operation| operation.operation_id == *id)
                        .ok_or_else(|| anyhow::anyhow!("{id} is left out but not published"))?;
                    anyhow::ensure!(
                        operation.tags == [left_out.tag],
                        "{id} is tagged {:?}, not {}",
                        operation.tags,
                        left_out.tag
                    );
                    Ok(operation.clone())
                })
                .collect::<anyhow::Result<_>>()?;
            Ok(JsonApiLeftOut {
                tag: left_out.tag,
                reason: left_out.reason,
                operations,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(JsonApiGroups { groups, left_out })
}

/// The checked-in form of [`api_groups`], read from the spec under `root`.
pub fn api_groups_json(root: &str) -> anyhow::Result<String> {
    let spec = serde_json::from_str(&std::fs::read_to_string(format!(
        "{root}/{OPENAPI_JSON_PATH}"
    ))?)?;
    Ok(crate::pretty(&api_groups(&spec)?)?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use bencher_endpoint::{API_GROUPS, LEFT_OUT};

    use super::{API_GROUPS_JSON_PATH, OPENAPI_JSON_PATH, api_groups, api_groups_json, operations};

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

    fn spec() -> serde_json::Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!("{ROOT}/{OPENAPI_JSON_PATH}")).unwrap(),
        )
        .unwrap()
    }

    fn ids(groups: &super::JsonApiGroups, tag: &str) -> Vec<String> {
        groups
            .groups
            .iter()
            .find(|group| group.tag == tag)
            .map_or_else(Vec::new, |group| {
                group
                    .operations
                    .iter()
                    .map(|operation| operation.operation_id.clone())
                    .collect()
            })
    }

    // Kills a stale checked-in file: a new operation lands with its group.
    #[test]
    fn api_groups_json_is_current() {
        let checked_in =
            std::fs::read_to_string(format!("{ROOT}/{API_GROUPS_JSON_PATH}")).unwrap_or_default();
        assert!(
            checked_in == api_groups_json(ROOT).unwrap(),
            "{API_GROUPS_JSON_PATH} is stale: run `cargo gen-docs api`"
        );
    }

    // Kills an operation in two groups, an operation tagged other than its group or its
    // left-out tag, a left-out tag that is a group's, a group whose tag lost its title, and a
    // tag in the spec that is neither a group's nor a left-out one, such as an unpublished
    // endpoint's.
    #[test]
    fn every_operation_carries_its_group_tag() {
        let spec = spec();
        let groups = api_groups(&spec).unwrap();
        let mut seen = BTreeSet::new();
        let tagged = groups
            .groups
            .iter()
            .map(|group| (group.tag, &group.operations))
            .chain(
                groups
                    .left_out
                    .iter()
                    .map(|left_out| (left_out.tag, &left_out.operations)),
            );
        for (tag, operations) in tagged {
            for operation in operations {
                assert_eq!(operation.tags, [tag], "{}", operation.operation_id);
                assert!(
                    seen.insert(operation.operation_id.clone()),
                    "{} is listed twice",
                    operation.operation_id
                );
            }
        }
        assert_eq!(seen.len(), operations(&spec).unwrap().len());

        for left_out in LEFT_OUT {
            assert!(
                API_GROUPS.iter().all(|group| group.tag != left_out.tag),
                "{}",
                left_out.tag
            );
        }
        let spec_tags = spec["tags"].as_array().unwrap();
        let names = spec_tags
            .iter()
            .filter_map(|tag| tag["name"].as_str())
            .collect::<BTreeSet<_>>();
        let expected = API_GROUPS
            .iter()
            .map(|group| group.tag)
            .chain(LEFT_OUT.iter().map(|left_out| left_out.tag))
            .collect::<BTreeSet<_>>();
        assert_eq!(names, expected, "the spec lists other tags");
        for group in API_GROUPS {
            assert!(
                spec_tags
                    .iter()
                    .any(|tag| tag["name"] == group.tag && tag["description"] == group.title),
                "{}",
                group.tag
            );
        }
    }

    // Kills a group by the first resource in a path, an order other than list, create, view,
    // update, delete, and the rest with each parent's operations together, and a sub-resource
    // folded into its parent.
    #[test]
    fn operations_belong_to_the_last_resource_in_their_path() {
        let groups = api_groups(&spec()).unwrap();
        assert_eq!(
            ids(&groups, "alerts"),
            ["proj_alerts_get", "proj_alert_get", "proj_alert_patch"]
        );
        assert_eq!(
            ids(&groups, "projects"),
            [
                "org_projects_get",
                "org_project_post",
                "project_get",
                "project_patch",
                "project_delete",
                "proj_badge_get",
                "proj_perf_get",
            ]
        );
        assert_eq!(
            ids(&groups, "keys"),
            [
                "proj_keys_get",
                "proj_key_post",
                "proj_key_get",
                "proj_key_patch",
                "proj_key_delete",
                "user_keys_get",
                "user_key_post",
                "user_key_get",
                "user_key_patch",
                "user_key_delete",
            ]
        );
        assert_eq!(
            ids(&groups, "invites"),
            [
                "org_invites_get",
                "org_invite_delete",
                "org_invite_resend_post"
            ]
        );
        assert_eq!(
            ids(&groups, "variants"),
            [
                "proj_variants_get",
                "proj_variant_post",
                "proj_variant_get",
                "proj_variant_patch",
                "proj_variant_delete",
            ]
        );
        assert_eq!(ids(&groups, "artifacts"), ["proj_artifact_get"]);
        assert_eq!(ids(&groups, "uploads").len(), 5);
        assert_eq!(ids(&groups, "changepoints").len(), 3);
        assert_eq!(ids(&groups, "run"), ["run_post"]);
        assert_eq!(
            ids(&groups, "organizations").last().map(String::as_str),
            Some("org_usage_get")
        );
        assert!(ids(&groups, "runners").contains(&"runner_key_post".to_owned()));
        assert!(!ids(&groups, "runners").contains(&"runner_channel".to_owned()));
        assert!(ids(&groups, "keys").contains(&"user_key_post".to_owned()));
        assert_eq!(
            ids(&groups, "specs"),
            [
                "specs_get",
                "specs_post",
                "spec_get",
                "spec_patch",
                "spec_delete",
                "runner_specs_get",
                "runner_specs_post",
                "runner_spec_delete",
            ]
        );
    }

    // Kills a generator that groups an operation tagged other than its group.
    #[test]
    fn an_operation_tagged_other_than_its_group_fails() {
        let spec = serde_json::json!({
            "paths": {
                "/v0/projects/{project}/badge": {
                    "get": { "operationId": "proj_badge_get", "tags": ["projects", "alerts"] }
                }
            }
        });
        let error = api_groups(&spec).unwrap_err().to_string();
        assert!(error.contains("not its group projects"), "{error}");
    }

    // Kills a new operation that no group takes and that is not left out.
    #[test]
    fn an_operation_in_no_group_fails() {
        let spec = serde_json::json!({
            "paths": {
                "/v0/widgets/{widget}/gears": {
                    "get": { "operationId": "widget_gears_get", "tags": ["widgets"] }
                }
            }
        });
        let error = api_groups(&spec).unwrap_err().to_string();
        assert!(error.contains("widget_gears_get"), "{error}");
        assert!(error.contains("in no API group"), "{error}");
    }
}
