use crate::{Action, Base, BatchSummary, CapResult, Capability, Check, ErrorCode, Metrics, Node, Outcome, Plan, SettleConfig, SettleReport, TreeRead};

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
    /// `act`, then wait for the app to go quiet (see `settle`). A backend that cannot watch events acts
    /// without waiting and says so in the report. Default: that.
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> {
        let o = self.act(app, action)?;
        Ok((o, SettleReport::skipped(cfg)))
    }
    /// Wait for the app to go quiet now, ignoring sources that were already firing when the wait began.
    /// Default: no wait, reported as unsupported.
    fn settle(&mut self, _app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { Ok(SettleReport::skipped(cfg)) }
    /// What `act` would do with this action right now, changing nothing (a dry run). Default: not supported.
    fn plan(&mut self, _app: &str, _action: &Action) -> Result<Plan, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode>;
    fn metrics(&mut self) -> Result<Metrics, ErrorCode>;
    /// Running apps the policy allows, by the exact names `tree` and `act` accept.
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `apps` with what is known of each (bundle id, pid, window count: see `AppInfo`). Default: the names only.
    fn app_infos(&mut self) -> Result<Vec<crate::AppInfo>, ErrorCode> { Ok(self.apps()?.into_iter().map(crate::AppInfo::named).collect()) }
    /// Whether the session behind this API is gone: its connection dropped, or it was replaced by a new one (a
    /// client that reconnected to a daemon). A new session has read nothing, and its taint, budgets, undo history
    /// and leases start again, so a caller that depends on them asks BEFORE each call. Default: no.
    fn session_was_reset(&self) -> bool { false }
    /// Lift a user stop (Escape twice) so actions are accepted again. Default: not supported.
    fn resume(&mut self) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// What the last failed call can add to its error code: which word the risky-action gate matched, when
    /// to retry a rate limit. `None` when there is nothing more to say.
    fn error_detail(&mut self) -> Option<String> { None }
    /// The approval id (from an earlier `approval_required`) the caller names for its next action, and only that
    /// one: an engine uses it to find the approval, and refuses if it does not belong to this action. Deliberately
    /// without a default: a wrapper that forgot to pass it on would swallow the id, and the retry would not find its
    /// approval. A backend with no approvals says so by ignoring it.
    fn set_approval_id(&mut self, id: Option<String>);
    /// The typed answer behind the last `approval_required` (id, what would happen, when it lapses), once. No default,
    /// for the same reason.
    fn approval_notice(&mut self) -> Option<crate::ApprovalNotice>;
    /// A `run_steps` batch of `planned` steps is about to begin. A daemon audits the bracket and a recording keeps the
    /// batch as one segment instead of one entry per step; the steps themselves are ordinary calls. Default: nothing.
    fn batch_begin(&mut self, _planned: usize, _rollback: bool) -> Result<(), ErrorCode> { Ok(()) }
    /// The batch is over (it ran to the end, or stopped, or was rolled back): how it went. Default: nothing.
    fn batch_end(&mut self, _summary: &BatchSummary) -> Result<(), ErrorCode> { Ok(()) }
    /// Clipboard and screenshots. Default: not supported.
    fn capability(&mut self, _req: &Capability) -> Result<CapResult, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The risky-action mode that applies to this session's next action (see `Engine::effective_risky`), asked for each
    /// `run_steps` step a recipe marked `risky`. `None`: this backend cannot say, and such a step is refused (fail
    /// closed), so a wrapper must pass the call on.
    fn risky_mode(&mut self) -> Option<crate::RiskyMode> { None }
}
