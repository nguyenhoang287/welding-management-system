//! UTC instants on the wire follow .NET's System.Text.Json shape: fractional
//! zeroes are trimmed, so 06:02:55.083380Z and 06:02:55.08338Z are the same
//! instant AND the same bytes. PostgreSQL always stores six digits, so without
//! this adapter two servers sharing one database still send different JSON.

use chrono::{DateTime, Utc};
use serde::Serializer;

pub fn format_dotnet_utc(value: DateTime<Utc>) -> String {
    let text = value.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let Some((seconds, fraction)) = text.split_once('.') else {
        return text;
    };
    let fraction = fraction.trim_end_matches('Z').trim_end_matches('0');
    if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    }
}

pub fn serialize<S>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&format_dotnet_utc(*value))
}

pub fn serialize_opt<S>(value: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        Some(value) => serializer.serialize_str(&format_dotnet_utc(*value)),
        None => serializer.serialize_none(),
    }
}
