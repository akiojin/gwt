//! AI client and utilities for Git Worktree Manager.
//!
//! This crate provides:
//! - [`client::AIClient`] — OpenAI Responses API client with retry logic
//! - [`api_key_check`] — Whether a service takes an API key
//! - [`branch_suggest`] — AI-powered branch name suggestions
//! - [`issue_classify`] — AI-powered issue classification
//! - [`model_endpoint`] — What a local model server offers and speaks
//! - [`session_converter`] — Session format conversion between agents
//! - [`error::AIError`] — Unified error type

pub mod api_key_check;
pub mod branch_suggest;
pub mod client;
pub mod error;
pub mod issue_classify;
pub mod model_endpoint;
pub mod models_probe;
pub mod session_converter;
pub mod work_summary;

pub use api_key_check::{check_api_key, KeyService};
pub use branch_suggest::{parse_suggestions, suggest_branch_name};
pub use client::{AIClient, ChatMessage};
pub use error::AIError;
pub use issue_classify::{classify_issue, parse_classify_response};
pub use model_endpoint::{
    list_company_models, listed_models, look_at_endpoint, ApiFormat, EndpointAddress, EndpointLook,
    EndpointProblem,
};
pub use models_probe::{
    is_valid_base_url, list_model_ids_blocking, list_models_blocking, parse_models_response,
    ModelInfo, ProbeError, PROBE_TIMEOUT,
};
pub use session_converter::{
    convert_session, get_encoder, ClaudeEncoder, CodexEncoder, OpenCodeEncoder, Role,
    SessionEncoder, SessionMessage,
};
pub use work_summary::{parse_work_summaries, summarize_work_purposes, WorkSummaryInput};
