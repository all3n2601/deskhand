use crate::{Action, CapResult, Capability, Check, ErrorCode, Metrics, Node, Outcome, SettleConfig, SettleReport};

/// What a caller can ask of an engine. Implemented by the in-process `Engine`
/// and by the RPC client, so the CLI (and later the SDKs) are written once.
pub trait Api {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode>;
    /// The tree with menus closed unless `menus` (see `Node::compact`). Callers that show a tree to a
    /// model use this; implementations that can read less override it.
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.tree(app)?;
        Ok(if menus { t } else { t.compact() })
    }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode>;
    /// `act`, then wait for the app to go quiet (see `settle`). A backend that cannot watch events acts
    /// without waiting and says so in the report. Default: that.
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> {
        let o = self.act(app, action)?;
        Ok((o, SettleReport::skipped(cfg)))
    }
    /// Wait for the app to go quiet now, ignoring sources that were already firing when the wait began.
    /// Default: no wait, reported as unsupported.
    fn settle(&mut self, _app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { Ok(SettleReport::skipped(cfg)) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode>;
    fn metrics(&mut self) -> Result<Metrics, ErrorCode>;
    /// Running apps the policy allows, by the exact names `tree` and `act` accept.
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Clipboard and screenshots. Default: not supported.
    fn capability(&mut self, _req: &Capability) -> Result<CapResult, ErrorCode> { Err(ErrorCode::Unsupported) }
}
