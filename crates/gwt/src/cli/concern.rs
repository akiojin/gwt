//! Machine-local tracking of user concerns (SPEC #4320).

use gwt_core::concern::{
    ConcernFilter, ConcernPatch, ConcernResolution, ConcernStore, MeasurementUpdate, NewConcern,
};
use gwt_github::SpecOpsError;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{CliEnv, CliParseError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConcernCommand {
    Create(NewConcern),
    Update {
        id: String,
        patch: ConcernPatch,
    },
    List(ConcernFilter),
    Measure {
        id: String,
        update: MeasurementUpdate,
    },
    Resolve {
        id: String,
        state: ConcernResolution,
    },
}

pub(super) fn parse(
    operation: &str,
    params: &Map<String, Value>,
) -> Result<ConcernCommand, CliParseError> {
    match operation {
        "concern.create" => decode(operation, params.clone()).map(ConcernCommand::Create),
        "concern.list" => decode(operation, params.clone()).map(ConcernCommand::List),
        "concern.update" => {
            let (id, fields) = take_id(operation, params)?;
            Ok(ConcernCommand::Update {
                id,
                patch: decode(operation, fields)?,
            })
        }
        "concern.measure" => {
            let (id, fields) = take_id(operation, params)?;
            Ok(ConcernCommand::Measure {
                id,
                update: decode(operation, fields)?,
            })
        }
        "concern.resolve" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Resolution {
                state: ConcernResolution,
            }
            let (id, fields) = take_id(operation, params)?;
            let resolution: Resolution = decode(operation, fields)?;
            Ok(ConcernCommand::Resolve {
                id,
                state: resolution.state,
            })
        }
        _ => Err(CliParseError::UnknownSubcommand(operation.to_string())),
    }
}

fn decode<T: DeserializeOwned>(
    operation: &str,
    params: Map<String, Value>,
) -> Result<T, CliParseError> {
    let hint = match operation {
        "concern.measure" => {
            "; required: id, cycle_id, measurement, owner_progress (one entry per owner Issue)"
        }
        "concern.resolve" => "; required: id, state",
        _ => "",
    };
    super::json_envelope::params_shape::decode("", &Value::Object(params))
        .map_err(|error| CliParseError::InvalidParams(format!("{operation}: {error}{hint}")))
}

fn take_id(
    operation: &str,
    params: &Map<String, Value>,
) -> Result<(String, Map<String, Value>), CliParseError> {
    let mut fields = params.clone();
    match fields.remove("id") {
        Some(Value::String(id)) if !id.trim().is_empty() => Ok((id, fields)),
        _ => Err(CliParseError::InvalidParams(format!(
            "{operation}: param `id` must be a non-empty string"
        ))),
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: ConcernCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    gwt_core::paths::record_operation_project_store(env.repo_path());
    let store = ConcernStore::for_repo(env.repo_path());
    let response = match command {
        ConcernCommand::Create(input) => encode(store.create(input))?,
        ConcernCommand::Update { id, patch } => encode(
            store
                .update(&id, patch)
                .map(|concern| serde_json::json!({"concern":concern})),
        )?,
        ConcernCommand::List(filter) => encode(store.list(filter))?,
        ConcernCommand::Measure { id, update } => encode(
            store
                .measure(&id, update)
                .map(|concern| serde_json::json!({"concern":concern})),
        )?,
        ConcernCommand::Resolve { id, state } => encode(store.resolve(&id, state))?,
    };
    out.push_str(&response);
    out.push('\n');
    Ok(0)
}

fn encode<T: Serialize>(result: gwt_core::Result<T>) -> Result<String, SpecOpsError> {
    let value = result.map_err(|error| SpecOpsError::Operation(error.to_string()))?;
    serde_json::to_string(&value).map_err(|error| SpecOpsError::Operation(error.to_string()))
}
