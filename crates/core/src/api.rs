use crate::{Action, Check, ErrorCode, Metrics, Node, Outcome};

/// What a caller can ask of an engine. Implemented by the in-process `Engine`
/// and by the RPC client, so the CLI (and later the SDKs) are written once.
pub trait Api {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode>;
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode>;
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode>;
    fn metrics(&mut self) -> Result<Metrics, ErrorCode>;
    /// Running apps the policy allows, by the exact names `tree` and `act` accept.
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
}
