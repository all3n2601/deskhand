use crate::{Base, TreeRead, Action, CapResult, Capability, Check, ErrorCode, Metrics, Node, Outcome};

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
    /// `tree_view`, numbered, and with only what changed since an earlier read of it when asked and when
    /// that is smaller. The default numbers nothing and always reads in full; engines that remember what a
    /// session was shown override it.
    fn tree_read(&mut self, app: &str, menus: bool, _since: Option<Base>) -> Result<TreeRead, ErrorCode> {
        Ok(TreeRead::Full { version: None, tree: self.tree_view(app, menus)? })
    }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode>;
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode>;
    fn metrics(&mut self) -> Result<Metrics, ErrorCode>;
    /// Running apps the policy allows, by the exact names `tree` and `act` accept.
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Clipboard and screenshots. Default: not supported.
    fn capability(&mut self, _req: &Capability) -> Result<CapResult, ErrorCode> { Err(ErrorCode::Unsupported) }
}
