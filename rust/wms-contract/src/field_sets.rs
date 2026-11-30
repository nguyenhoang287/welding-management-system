//! Wire shapes of the per-project column configuration.
//!
//! <para>These are the JSON shapes FieldSetEndpoints already serves: a GET
//! answers with the current project version plus the one entity's columns, and a
//! PUT carries that same version so a stale editor gets 409 instead of silently
//! overwriting a colleague. Keeping the shapes here means the Rust server cannot
//! invent a second casing for a field the desktop already renders.</para>

use serde::{Deserialize, Serialize};

/// The columns one entity has on one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldSetResponse {
    pub version: i32,
    pub entity: String,
    pub hidden_columns: Vec<String>,
    pub custom_fields: Vec<CustomFieldPayload>,
}

/// One custom column as the screen renders it. 'type' is a Rust keyword, so the
/// field is renamed on the wire instead of being spelled 'fieldType'.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldPayload {
    #[serde(alias = "Key")]
    pub key: String,
    #[serde(alias = "Label")]
    pub label: String,
    #[serde(rename = "type", alias = "Type")]
    pub field_type: String,
    #[serde(alias = "Order")]
    pub order: i32,
}

/// The PUT body. Absent arrays mean 'nothing was sent', which the service turns
/// into empty lists - the same reading the .NET nullable properties get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldSetPayload {
    pub version: i32,
    #[serde(default, alias = "HiddenColumns")]
    pub hidden_columns: Option<Vec<String>>,
    #[serde(default, alias = "CustomFields")]
    pub custom_fields: Option<Vec<CustomFieldPayload>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_response_uses_the_dotnet_camel_case_shape() {
        let response = FieldSetResponse {
            version: 7,
            entity: "Drawing".into(),
            hidden_columns: vec!["notes".into()],
            custom_fields: vec![CustomFieldPayload {
                key: "PaintCode".into(),
                label: "Ma son".into(),
                field_type: "Text".into(),
                order: 9,
            }],
        };
        let json = serde_json::to_value(response).unwrap();
        assert_eq!(json["version"], 7);
        assert_eq!(json["entity"], "Drawing");
        assert_eq!(json["hiddenColumns"][0], "notes");
        assert_eq!(json["customFields"][0]["type"], "Text");
        assert!(json.get("fieldType").is_none());
    }

    #[test]
    fn the_put_body_accepts_missing_arrays_and_pascal_case_aliases() {
        let bare: FieldSetPayload =
            serde_json::from_value(serde_json::json!({ "version": 2 })).unwrap();
        assert!(bare.hidden_columns.is_none());
        assert!(bare.custom_fields.is_none());

        let aliased: FieldSetPayload = serde_json::from_value(serde_json::json!({
            "version": 3,
            "HiddenColumns": ["notes"],
            "CustomFields": [{ "Key": "Code", "Label": "Code", "Type": "Text", "Order": 0 }]
        }))
        .unwrap();
        assert_eq!(aliased.hidden_columns.unwrap().len(), 1);
        assert_eq!(aliased.custom_fields.unwrap()[0].field_type, "Text");
    }
}
