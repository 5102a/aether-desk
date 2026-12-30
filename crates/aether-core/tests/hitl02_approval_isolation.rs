//! HITL02 · AD-2027-OKR6 approval isolation evidence (in-process, loopback-only fixtures).
//!
//! Proves, per tier (T2 and T3), that the ApprovalGate honours the frozen TTLs, binds every
//! one-time ticket to the exact original request, never caches a grant, fails closed with
//! `-32008` and zero execution when the audit sink cannot be written, and that a signed ticket
//! is only ever released to the local Host: remote peers, including the challenge owner, see
//! state alone over 0x1D and may only Deny or Cancel. Execution is simulated by a counter that
//! is incremented only after the gate returns a permit (gate-level cases) or by a fake CLI
//! invocation log (hub-level cases). Physical confirmation marks below are simulated; they are
//! not L3 evidence.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use aether_core::agent_hub::access::AccessTier;
use aether_core::agent_hub::approval::{ApprovalGate, GateError, GatePermit, GateRequest};
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::{
    AuditLogger, AuditRecordV2Input, AuditSink, ChainVerifyResult, ResilientAuditSink,
};
use aether_core::protocol::approval::{
    AgentRpcRequestV2, ApprovalChallenge, ApprovalDecisionPayload, ApprovalMode, ApprovalState,
    ApprovalStatusQuery, ApprovalTicket, AuditChainAnchor, CallerKind, ConfirmationChannel,
    HitlErrorCode, RiskTier, AGENT_RPC_V2_VERSION, APPROVAL_GRANT_TTL_MS,
};

// ───────────────────────────── fixtures ─────────────────────────────

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aether-hitl02-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Audit sink whose failure is toggled at runtime so a case can break the sink between the
/// challenge, the decision, and the consume.
struct ToggleFailSink {
    fail: Arc<AtomicBool>,
    inner: Arc<AuditLogger>,
}

impl AuditSink for ToggleFailSink {
    fn write_entry(
        &self,
        input: AuditRecordV2Input,
    ) -> Result<aether_core::protocol::approval::AuditLogEntryV2, String> {
        if self.fail.load(Ordering::SeqCst) {
            return Err("disk offline (injected)".to_string());
        }
        self.inner.write_entry(input)
    }

    fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor> {
        self.inner.tail_anchor(trace_id)
    }

    fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
        self.inner.verify_chain()
    }
}

/// One gated method + arguments representing a risk tier.
struct TierSpec {
    tier: RiskTier,
    method: &'static str,
    params: serde_json::Value,
    ttl_ms: u64,
    /// The same tier exercised through the Hub executor (`message/send` is the only gated
    /// method the fake CLI agent implements).
    hub_method: &'static str,
}

fn message_send_params() -> serde_json::Value {
    serde_json::json!({
        "message": { "role": "user", "parts": [{ "kind": "text", "text": "ping" }] }
    })
}

fn tier_specs() -> [TierSpec; 2] {
    [
        TierSpec {
            tier: RiskTier::T2RemoteControl,
            method: "workspace.write_file",
            params: serde_json::json!({ "path": "notes.txt" }),
            ttl_ms: aether_core::protocol::approval::APPROVAL_TTL_T1_T2_MS,
            hub_method: "message/send",
        },
        TierSpec {
            tier: RiskTier::T3Destructive,
            method: "workspace.delete_file",
            params: serde_json::json!({ "path": "notes.txt" }),
            ttl_ms: aether_core::protocol::approval::APPROVAL_TTL_T3_MS,
            hub_method: "workspace.delete_file",
        },
    ]
}

/// Gate under a controllable clock with a simulated execution counter.
struct Fixture {
    _dir: TempDir,
    logger: Arc<AuditLogger>,
    fail: Arc<AtomicBool>,
    now: Arc<AtomicU64>,
    exec: Arc<AtomicUsize>,
    gate: ApprovalGate,
    trace: String,
}

const T0: u64 = 1_700_000_000_000;

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        let logger = Arc::new(AuditLogger::new(dir.path().join("audit.jsonl")));
        let fail = Arc::new(AtomicBool::new(false));
        let now = Arc::new(AtomicU64::new(T0));
        let now_c = Arc::clone(&now);
        let gate = ApprovalGate::new(
            "dev-host",
            ResilientAuditSink::new(Arc::new(ToggleFailSink {
                fail: Arc::clone(&fail),
                inner: Arc::clone(&logger),
            })),
        )
        .with_clock(Arc::new(move || now_c.load(Ordering::SeqCst)));
        Self {
            _dir: dir,
            logger,
            fail,
            now,
            exec: Arc::new(AtomicUsize::new(0)),
            gate,
            trace: format!("trace-{label}"),
        }
    }

    fn exec(&self) -> usize {
        self.exec.load(Ordering::SeqCst)
    }

    fn audit(&self, action: &str) -> Vec<aether_core::protocol::approval::AuditLogEntryV2> {
        self.logger
            .read_all_v2()
            .expect("audit readable")
            .0
            .into_iter()
            .filter(|e| e.action == action)
            .collect()
    }

    fn request<'a>(
        &'a self,
        request_id: &'a str,
        task_id: &'a str,
        peer: &'a str,
        kind: CallerKind,
        spec: &'a TierSpec,
        ticket: Option<&'a ApprovalTicket>,
    ) -> GateRequest<'a> {
        GateRequest {
            request_id,
            task_id,
            trace_id: &self.trace,
            caller_peer: peer,
            caller_kind: kind,
            method: spec.method,
            params: &spec.params,
            peer_supports_v2: true,
            approval_ticket: ticket,
            local_auto_approve: false,
        }
    }

    /// Simulated execution: the counter only moves after the gate hands out a permit.
    fn attempt(&self, req: GateRequest<'_>) -> Result<GatePermit, GateError> {
        let permit = self.gate.authorize_or_challenge(req)?;
        if matches!(permit, GatePermit::TicketConsumed { .. }) {
            self.exec.fetch_add(1, Ordering::SeqCst);
        }
        Ok(permit)
    }

    fn challenge_for(
        &self,
        request_id: &str,
        task_id: &str,
        peer: &str,
        kind: CallerKind,
        spec: &TierSpec,
    ) -> ApprovalChallenge {
        let err = self
            .attempt(self.request(request_id, task_id, peer, kind, spec, None))
            .expect_err("gated call must raise a challenge");
        assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
        let exec_before = self.exec();
        let challenge = err.challenge.expect("challenge payload");
        assert_eq!(challenge.risk_tier, spec.tier);
        assert!(challenge.requires_physical_confirm);
        assert_eq!(
            challenge.expires_at_unix_ms - challenge.issued_at_unix_ms,
            spec.ttl_ms
        );
        assert_eq!(challenge.canonical_args_sha256.len(), 64);
        assert_eq!(
            self.exec(),
            exec_before,
            "raising a challenge never executes"
        );
        *challenge
    }

    fn decision(
        ch: &ApprovalChallenge,
        mode: ApprovalMode,
        channel: ConfirmationChannel,
    ) -> ApprovalDecisionPayload {
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode,
            channel,
            approver_id: "local-host-user".into(),
            decided_at_unix_ms: T0,
            reason: None,
        }
    }

    fn local_approve(&self, ch: &ApprovalChallenge) -> ApprovalTicket {
        let ev = self
            .gate
            .decide(Fixture::decision(
                ch,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ))
            .expect("local physical approval");
        assert_eq!(ev.state, ApprovalState::Approved);
        ev.ticket.expect("local approval mints a ticket")
    }

    /// Fresh challenge + local approval, returning the Host-held ticket.
    fn approved_ticket(
        &self,
        request_id: &str,
        task_id: &str,
        peer: &str,
        kind: CallerKind,
        spec: &TierSpec,
    ) -> ApprovalTicket {
        let ch = self.challenge_for(request_id, task_id, peer, kind, spec);
        self.local_approve(&ch)
    }

    fn status(
        &self,
        ch: &ApprovalChallenge,
        peer: &str,
    ) -> Result<aether_core::protocol::approval::ApprovalStatusEvent, GateError> {
        self.gate
            .query_status_for_peer(&ch.challenge_id, &ch.request_id, peer)
    }

    fn local_status(
        &self,
        ch: &ApprovalChallenge,
    ) -> Option<aether_core::protocol::approval::ApprovalStatusEvent> {
        self.gate.query_status(&ch.challenge_id, &ch.request_id)
    }
}

// ───────────────────────── gate-level cases (run per tier) ─────────────────────────

const OWNER: &str = "peer-owner";
const ATTACKER: &str = "peer-attacker";

/// Normal: the local Host approves and consumes the ticket exactly once; replay never executes.
fn normal_local_ticket_executes_exactly_once(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket(
        "req-local",
        "task-local",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    assert_eq!(ticket.risk_tier, spec.tier);
    assert_eq!(ticket.channel, ConfirmationChannel::PhysicalConfirm);
    assert_eq!(ticket.mode, ApprovalMode::ApproveOnce);
    assert_eq!(
        ticket.expires_at_unix_ms - ticket.issued_at_unix_ms,
        APPROVAL_GRANT_TTL_MS
    );
    assert_eq!(ticket.request_id, "req-local");
    assert_eq!(fx.exec(), 0, "approval alone never executes");
    let permit = fx
        .attempt(fx.request(
            "req-local",
            "task-local",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ))
        .expect("bound ticket consumes");
    assert!(
        matches!(permit, GatePermit::TicketConsumed { ref ticket_id, .. } if *ticket_id == ticket.ticket_id)
    );
    assert_eq!(fx.exec(), 1, "exactly one execution");
    let replay = fx
        .attempt(fx.request(
            "req-local",
            "task-local",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ))
        .expect_err("replay rejected");
    assert_eq!(replay.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.exec(), 1, "replay never executes");
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.audit("approval_challenge").len(), 1);
    assert_eq!(fx.audit("approval_decision").len(), 1);
    assert_eq!(fx.audit("ticket_consume").len(), 1);
    assert_eq!(fx.audit("ticket_bypass_rejected").len(), 1);
}

/// Normal: remote owner never receives the ticket; the identical retry executes once via the
/// Host-held ticket, and a second retry raises a fresh challenge instead of executing.
fn normal_remote_owner_state_only_then_host_bound_retry(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for("req-own", "task-own", OWNER, CallerKind::RemotePeer, spec);
    let pending = fx.status(&ch, OWNER).expect("owner sees pending");
    assert_eq!(pending.state, ApprovalState::Pending);
    assert!(pending.ticket.is_none());
    let ticket = fx.local_approve(&ch);
    let approved = fx.status(&ch, OWNER).expect("owner sees approved");
    assert_eq!(approved.state, ApprovalState::Approved);
    assert!(
        approved.ticket.is_none(),
        "0x1D never hands a ticket to a remote owner"
    );
    assert_eq!(approved.error_code, None);
    assert_eq!(fx.audit("approval_ticket_withheld").len(), 1);
    let local = fx
        .local_status(&ch)
        .expect("local host still holds the ticket");
    assert_eq!(
        local.ticket.expect("local ticket").ticket_id,
        ticket.ticket_id
    );
    assert_eq!(fx.exec(), 0);
    let permit = fx
        .attempt(fx.request(
            "req-own",
            "task-own",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect("identical retry consumes the Host-held ticket");
    assert!(
        matches!(permit, GatePermit::TicketConsumed { ref ticket_id, .. } if *ticket_id == ticket.ticket_id)
    );
    assert_eq!(fx.exec(), 1);
    let again = fx
        .attempt(fx.request(
            "req-own",
            "task-own",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("second retry must re-challenge");
    assert_eq!(again.code, HitlErrorCode::ApprovalRequired);
    assert!(again.challenge.is_some());
    assert_ne!(again.challenge.unwrap().challenge_id, ch.challenge_id);
    assert_eq!(fx.exec(), 1, "exactly one execution");
}

/// Normal: Deny and owner Cancel terminate without a ticket and without execution.
fn normal_deny_and_owner_cancel_never_execute(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for("req-deny", "task-deny", OWNER, CallerKind::RemotePeer, spec);
    let denied = fx
        .gate
        .decide(Fixture::decision(
            &ch,
            ApprovalMode::Deny,
            ConfirmationChannel::VoiceHintOnly,
        ))
        .expect("local deny");
    assert_eq!(denied.state, ApprovalState::Denied);
    assert_eq!(
        denied.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(denied.ticket.is_none());
    assert!(
        fx.status(&ch, OWNER).is_err(),
        "denied challenge is settled"
    );
    let ch2 = fx.challenge_for(
        "req-cancel",
        "task-cancel",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let canceled = fx
        .gate
        .decide_for_peer(
            Fixture::decision(
                &ch2,
                ApprovalMode::Cancel,
                ConfirmationChannel::VoiceHintOnly,
            ),
            OWNER,
        )
        .expect("remote owner may cancel");
    assert_eq!(canceled.state, ApprovalState::Canceled);
    assert_eq!(
        canceled.error_code,
        Some(HitlErrorCode::RequestCanceledOrTimedOut.code())
    );
    assert!(canceled.ticket.is_none());
    assert_eq!(fx.gate.pending_count(), 0);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
}

/// Negative: the challenge expires exactly at the tier TTL (T2 120 s / T3 60 s).
fn negative_challenge_expires_at_tier_ttl(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for("req-ttl", "task-ttl", OWNER, CallerKind::RemotePeer, spec);
    assert_eq!(
        spec.ttl_ms,
        if spec.tier == RiskTier::T3Destructive {
            60_000
        } else {
            120_000
        }
    );
    fx.now.fetch_add(spec.ttl_ms - 1, Ordering::SeqCst);
    let still = fx.status(&ch, OWNER).expect("pending one ms before TTL");
    assert_eq!(still.state, ApprovalState::Pending);
    fx.now.fetch_add(1, Ordering::SeqCst);
    let err = fx
        .gate
        .decide(Fixture::decision(
            &ch,
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        ))
        .expect_err("approval at TTL must expire");
    assert_eq!(err.code, HitlErrorCode::ApprovalExpired);
    assert_eq!(fx.gate.pending_count(), 0);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
    // The expiry sweep writes exactly one terminal record for the challenge.
    assert_eq!(fx.audit("approval_expire").len(), 1);
    assert_eq!(fx.audit("approval_expire")[0].decision, "challenge_expired");
    assert_eq!(
        fx.audit("approval_expire")[0].error_code,
        Some(HitlErrorCode::ApprovalExpired.code())
    );
}

/// Negative: the grant expires exactly at 15 s on the explicit and the Host-held path.
fn negative_ticket_expires_at_15s(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket(
        "req-grant",
        "task-grant",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.now
        .fetch_add(APPROVAL_GRANT_TTL_MS - 1, Ordering::SeqCst);
    let permit = fx
        .attempt(fx.request(
            "req-grant",
            "task-grant",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ))
        .expect("ticket valid one ms before grant TTL");
    assert!(matches!(permit, GatePermit::TicketConsumed { .. }));
    assert_eq!(fx.exec(), 1);

    let ticket2 = fx.approved_ticket(
        "req-grant2",
        "task-grant2",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.now.fetch_add(APPROVAL_GRANT_TTL_MS, Ordering::SeqCst);
    let err = fx
        .attempt(fx.request(
            "req-grant2",
            "task-grant2",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket2),
        ))
        .expect_err("ticket at grant TTL must expire");
    assert_eq!(err.code, HitlErrorCode::ApprovalExpired);
    assert_eq!(fx.gate.issued_ticket_count(), 0);

    let ticket3 = fx.approved_ticket(
        "req-grant3",
        "task-grant3",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.now
        .fetch_add(APPROVAL_GRANT_TTL_MS + 1, Ordering::SeqCst);
    let retrigger = fx
        .attempt(fx.request(
            "req-grant3",
            "task-grant3",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("Host-held ticket past its TTL never executes");
    assert_eq!(
        retrigger.code,
        HitlErrorCode::ApprovalExpired,
        "expired Host-held grant surfaces -32007"
    );
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    let fresh = fx
        .attempt(fx.request(
            "req-grant3",
            "task-grant3",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("after expiry the same action must re-challenge");
    assert_eq!(fresh.code, HitlErrorCode::ApprovalRequired);
    assert_ne!(fresh.challenge.unwrap().challenge_id, ticket3.challenge_id);
    assert_eq!(fx.exec(), 1, "only the first, timely ticket executed");
}

/// Negative: revocation (task cancel) disarms the issued ticket on both paths.
fn negative_revocation_disarms_ticket(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-revoke",
        "task-revoke",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let ticket = fx.local_approve(&ch);
    let canceled = fx
        .gate
        .cancel_by_task("task-revoke")
        .expect("cancel disarms ticket");
    assert_eq!(canceled.state, ApprovalState::Canceled);
    assert!(canceled.ticket.is_none());
    let err = fx
        .attempt(fx.request(
            "req-revoke",
            "task-revoke",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ))
        .expect_err("revoked ticket rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    let retrigger = fx
        .attempt(fx.request(
            "req-revoke",
            "task-revoke",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("revoked Host-held ticket rejected");
    assert_eq!(retrigger.code, HitlErrorCode::ApprovalRequired);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
    assert_eq!(fx.audit("approval_cancel").len(), 1);
}

/// Negative: remote approval injection by the owner (approve-tier peer, forged physical mark,
/// voice channel) is rejected with `-32011`; nothing is minted or executed.
fn negative_remote_approval_injection(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-inject",
        "task-inject",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    for (mode, channel, reason) in [
        (
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
            "remote_approve_rejected",
        ),
        (
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::VoiceHintOnly,
            "remote_approve_rejected",
        ),
        (
            ApprovalMode::Timeout,
            ConfirmationChannel::VoiceHintOnly,
            "remote_approve_rejected",
        ),
        (
            ApprovalMode::Expire,
            ConfirmationChannel::VoiceHintOnly,
            "remote_approve_rejected",
        ),
        (
            ApprovalMode::Deny,
            ConfirmationChannel::PhysicalConfirm,
            "remote_physical_confirm_rejected",
        ),
    ] {
        let err = fx
            .gate
            .decide_for_peer(Fixture::decision(&ch, mode, channel), OWNER)
            .expect_err("remote decision outside Deny/Cancel must be rejected");
        assert_eq!(
            err.code,
            HitlErrorCode::ApprovalBypassRejected,
            "{mode:?}/{channel:?}"
        );
        assert_eq!(fx.gate.pending_count(), 1, "challenge stays pending");
        assert_eq!(fx.gate.issued_ticket_count(), 0);
        assert!(fx
            .audit("approval_decision_rejected")
            .iter()
            .any(|e| e.decision == reason && !e.allowed));
    }
    assert_eq!(fx.status(&ch, OWNER).unwrap().state, ApprovalState::Pending);
    assert_eq!(fx.exec(), 0);
    // Symmetry: a remote approval aimed at an unknown challenge is a bypass (-32011) with the
    // same public message as any other remote approval attempt, never a "not found" (-32007).
    let rejected_before = fx.audit("approval_decision_rejected").len();
    let mut unknown = Fixture::decision(
        &ch,
        ApprovalMode::ApproveOnce,
        ConfirmationChannel::PhysicalConfirm,
    );
    unknown.challenge_id = "chl_unknown".into();
    let err = fx
        .gate
        .decide_for_peer(unknown, OWNER)
        .expect_err("unknown remote approval");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(
        err.message,
        "remote peer may only deny or cancel without physical confirmation"
    );
    assert_eq!(fx.gate.audit_write_failures(), 0);
    let rejected = fx.audit("approval_decision_rejected");
    assert_eq!(
        rejected.len(),
        rejected_before + 1,
        "the unknown-challenge rejection adds exactly one audit entry"
    );
    assert!(rejected
        .last()
        .is_some_and(|e| e.decision == "remote_approve_rejected" && !e.allowed));
}

/// Negative: a non-owner remote (even with Approve tier semantics at the gate) cannot decide or
/// inspect the owner's challenge.
fn negative_non_owner_cannot_decide_or_inspect(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-nonowner",
        "task-nonowner",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    for mode in [
        ApprovalMode::ApproveOnce,
        ApprovalMode::Deny,
        ApprovalMode::Cancel,
    ] {
        let err = fx
            .gate
            .decide_for_peer(
                Fixture::decision(&ch, mode, ConfirmationChannel::VoiceHintOnly),
                ATTACKER,
            )
            .expect_err("non-owner decision rejected");
        assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    }
    let err = fx
        .status(&ch, ATTACKER)
        .expect_err("non-owner status rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    fx.local_approve(&ch);
    let leak = fx
        .status(&ch, ATTACKER)
        .expect_err("non-owner cannot fetch the ticket");
    assert_eq!(leak.code, HitlErrorCode::ApprovalBypassRejected);
    let cross = fx
        .attempt(fx.request(
            "req-nonowner",
            "task-nonowner",
            ATTACKER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("non-owner identical retry must not consume the owner ticket");
    assert_eq!(cross.code, HitlErrorCode::ApprovalRequired);
    assert_eq!(
        fx.gate.issued_ticket_count(),
        1,
        "owner ticket stays armed for its owner"
    );
    assert_eq!(fx.exec(), 0);
}

/// Negative: voice is hint-only; a local voice "approval" never approves T2/T3.
fn negative_voice_channel_never_approves(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-voice",
        "task-voice",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let err = fx
        .gate
        .decide(Fixture::decision(
            &ch,
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::VoiceHintOnly,
        ))
        .expect_err("voice cannot approve");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.gate.pending_count(), 1);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
    assert_eq!(fx.audit("approval_bypass_attempt").len(), 1);
}

/// Negative: tampering with any bound request field is rejected and the original stays single-use.
fn negative_tampered_request_binding(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket("req-bind", "task-bind", OWNER, CallerKind::RemotePeer, spec);
    let other_params = serde_json::json!({ "path": "skills/demo/SKILL.md" });
    let attempts: Vec<GateRequest<'_>> = vec![
        GateRequest {
            params: &other_params,
            ..fx.request(
                "req-bind",
                "task-bind",
                OWNER,
                CallerKind::RemotePeer,
                spec,
                Some(&ticket),
            )
        },
        fx.request(
            "req-other",
            "task-bind",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ),
        fx.request(
            "req-bind",
            "task-other",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ),
        fx.request(
            "req-bind",
            "task-bind",
            ATTACKER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ),
        fx.request(
            "req-bind",
            "task-bind",
            "local",
            CallerKind::LocalUser,
            spec,
            Some(&ticket),
        ),
    ];
    for req in attempts {
        let err = fx.attempt(req).expect_err("tampered binding rejected");
        assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    }
    // Method swap: use the ticket against the other tier's method.
    let specs = tier_specs();
    let other = specs.iter().find(|s| s.tier != spec.tier).unwrap();
    let err = fx
        .attempt(fx.request(
            "req-bind",
            "task-bind",
            OWNER,
            CallerKind::RemotePeer,
            other,
            Some(&ticket),
        ))
        .expect_err("method swap rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(
        fx.gate.issued_ticket_count(),
        1,
        "rejected attempts never burn the ticket"
    );
    assert_eq!(fx.exec(), 0);
    fx.attempt(fx.request(
        "req-bind",
        "task-bind",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        Some(&ticket),
    ))
    .expect("original binding still consumes once");
    assert_eq!(fx.exec(), 1);
}

/// Negative: forged ticket material (signature, nonce, mode, channel, tier) is rejected.
fn negative_forged_ticket_material(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket(
        "req-forge",
        "task-forge",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let mut forged = ticket.clone();
    forged.signature_hex = format!("0{}", &ticket.signature_hex[1..]);
    forged.nonce = "f".repeat(32);
    forged.mode = ApprovalMode::Deny;
    forged.channel = ConfirmationChannel::VoiceHintOnly;
    forged.risk_tier = if spec.tier == RiskTier::T3Destructive {
        RiskTier::T2RemoteControl
    } else {
        RiskTier::T3Destructive
    };
    let err = fx
        .attempt(fx.request(
            "req-forge",
            "task-forge",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&forged),
        ))
        .expect_err("forged ticket rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    let mut unknown = ticket.clone();
    unknown.ticket_id = "tkt_unknown".into();
    let err = fx
        .attempt(fx.request(
            "req-forge",
            "task-forge",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&unknown),
        ))
        .expect_err("unknown ticket id rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    let mut voice = ticket.clone();
    voice.signature_hex = String::new();
    let err = fx
        .attempt(fx.request(
            "req-forge",
            "task-forge",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&voice),
        ))
        .expect_err("unsigned ticket rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.gate.issued_ticket_count(), 1);
    assert_eq!(fx.exec(), 0);
}

/// Negative: an unverified peer presenting a real ticket, or a peer without v2, never executes.
fn negative_unverified_and_v1_peers(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket("req-unv", "task-unv", OWNER, CallerKind::RemotePeer, spec);
    let err = fx
        .attempt(fx.request(
            "req-unv",
            "task-unv",
            OWNER,
            CallerKind::UnverifiedPeer,
            spec,
            Some(&ticket),
        ))
        .expect_err("unverified peer denied");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(
        fx.gate.issued_ticket_count(),
        1,
        "unverified presentation never burns the ticket"
    );
    let mut no_v2 = fx.request(
        "req-v1",
        "task-v1",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        None,
    );
    no_v2.peer_supports_v2 = false;
    let err = fx.attempt(no_v2).expect_err("v1 downgrade denied");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.exec(), 0);
}

/// Negative: audit sink unavailable at challenge time (`new_without_audit_sink`): `-32008`,
/// nothing queued, nothing executed.
fn negative_audit_unavailable_at_challenge(fx: &Fixture, spec: &TierSpec) {
    let _ = fx;
    let gate = ApprovalGate::new_without_audit_sink("dev-noaudit");
    let req = GateRequest {
        request_id: "req-noaudit",
        task_id: "task-noaudit",
        trace_id: "trace-noaudit",
        caller_peer: OWNER,
        caller_kind: CallerKind::RemotePeer,
        method: spec.method,
        params: &spec.params,
        peer_supports_v2: true,
        approval_ticket: None,
        local_auto_approve: true,
    };
    let err = gate.authorize_or_challenge(req).expect_err("no audit sink");
    assert_eq!(err.code, HitlErrorCode::AuditSinkUnavailable);
    assert!(err.challenge.is_none());
    assert_eq!(gate.pending_count(), 0);
    assert_eq!(gate.issued_ticket_count(), 0);
}

/// Negative: audit sink breaks before the decision: `-32008`, challenge stays pending, no ticket.
fn negative_audit_unavailable_at_decision(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-auditd",
        "task-auditd",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.fail.store(true, Ordering::SeqCst);
    let err = fx
        .gate
        .decide(Fixture::decision(
            &ch,
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        ))
        .expect_err("decision without audit fails closed");
    assert_eq!(err.code, HitlErrorCode::AuditSinkUnavailable);
    assert_eq!(
        fx.gate.pending_count(),
        1,
        "challenge is neither approved nor dropped"
    );
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    let retry = fx
        .attempt(fx.request(
            "req-auditd",
            "task-auditd",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("no Host-held ticket exists");
    assert_eq!(
        retry.code,
        HitlErrorCode::ApprovalBypassRejected,
        "pending task cannot be re-challenged"
    );
    assert_eq!(fx.exec(), 0);
    assert_eq!(
        fx.gate.audit_write_failures(),
        0,
        "checked writes do not count as lifecycle failures"
    );
}

/// Negative: audit sink breaks before the consume: `-32008` on both the explicit and the
/// Host-held path, the ticket is not burned, and execution stays at zero.
fn negative_audit_unavailable_at_consume(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket(
        "req-auditc",
        "task-auditc",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.fail.store(true, Ordering::SeqCst);
    let err = fx
        .attempt(fx.request(
            "req-auditc",
            "task-auditc",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            Some(&ticket),
        ))
        .expect_err("consume without audit fails closed");
    assert_eq!(err.code, HitlErrorCode::AuditSinkUnavailable);
    assert_eq!(
        fx.gate.issued_ticket_count(),
        1,
        "ticket is not consumed without an audit record"
    );
    assert_eq!(fx.exec(), 0);
    let consumed = fx.audit("ticket_consume").len();
    assert_eq!(
        consumed, 0,
        "no consume record may exist for a failed consume"
    );
    // Same fail-closed guarantee on the no-ticket (Host-held) path.
    let err = fx
        .attempt(fx.request(
            "req-auditc",
            "task-auditc",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("Host-held consume without audit fails closed");
    assert_eq!(err.code, HitlErrorCode::AuditSinkUnavailable);
    assert_eq!(
        fx.gate.issued_ticket_count(),
        1,
        "Host-held ticket survives the audit failure"
    );
    assert_eq!(fx.exec(), 0);
    assert_eq!(fx.audit("ticket_consume").len(), 0);
    fx.fail.store(false, Ordering::SeqCst);
    fx.attempt(fx.request(
        "req-auditc",
        "task-auditc",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        None,
    ))
    .expect("audit restored: Host-held ticket consumes once");
    assert_eq!(fx.exec(), 1);
}

/// Negative: no cache. After a T2/T3 grant is consumed, re-triggering the same action (new or
/// identical request id) raises a fresh challenge; local auto-approve never applies.
fn negative_no_cache_retrigger_rechallenges(fx: &Fixture, spec: &TierSpec) {
    let ticket = fx.approved_ticket(
        "req-cache",
        "task-cache",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    fx.attempt(fx.request(
        "req-cache",
        "task-cache",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        Some(&ticket),
    ))
    .expect("first trigger executes");
    assert_eq!(fx.exec(), 1);
    for key in ["req-cache", "req-cache-2"] {
        let err = fx
            .attempt(fx.request(
                key,
                if key == "req-cache" {
                    "task-cache"
                } else {
                    "task-cache-2"
                },
                OWNER,
                CallerKind::RemotePeer,
                spec,
                None,
            ))
            .expect_err("second trigger of the same action must re-challenge");
        assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
        assert!(err.challenge.is_some());
    }
    let mut auto = fx.request(
        "req-auto",
        "task-auto",
        "local",
        CallerKind::LocalUser,
        spec,
        None,
    );
    auto.local_auto_approve = true;
    let err = fx
        .attempt(auto)
        .expect_err("auto_approve never applies to T2/T3");
    assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
    assert_eq!(fx.exec(), 1);
    assert_eq!(
        spec.tier.forbids_cache(),
        spec.tier == RiskTier::T3Destructive
    );
}

/// Negative: decision bound to a different request id, or out of FIFO order, is rejected.
fn negative_decision_binding_and_fifo(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-fifo-1",
        "task-fifo-1",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let ch2 = fx.challenge_for(
        "req-fifo-2",
        "task-fifo-2",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let mut wrong = Fixture::decision(
        &ch,
        ApprovalMode::ApproveOnce,
        ConfirmationChannel::PhysicalConfirm,
    );
    wrong.request_id = "req-other".into();
    let err = fx
        .gate
        .decide(wrong)
        .expect_err("request id mismatch rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    let err = fx
        .gate
        .decide(Fixture::decision(
            &ch2,
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        ))
        .expect_err("out-of-order decision rejected");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.gate.pending_count(), 2);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
}

/// Normal: the status lifecycle is fully reconcilable. Owner sees Approved without a ticket,
/// the local Host sees the same challenge, and after the single consume the challenge is gone.
fn normal_status_lifecycle_reconciles(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for("req-life", "task-life", OWNER, CallerKind::RemotePeer, spec);
    let ticket = fx.local_approve(&ch);
    let owner_view = fx.status(&ch, OWNER).expect("owner status");
    assert_eq!(owner_view.state, ApprovalState::Approved);
    assert!(owner_view.ticket.is_none());
    assert_eq!(
        fx.local_status(&ch).unwrap().ticket.map(|t| t.ticket_id),
        Some(ticket.ticket_id.clone())
    );
    fx.attempt(fx.request(
        "req-life",
        "task-life",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        None,
    ))
    .expect("single consume");
    assert!(
        fx.status(&ch, OWNER).is_err(),
        "consumed challenge leaves the status index"
    );
    assert!(fx.local_status(&ch).is_none());
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 1);
    assert_eq!(fx.audit("approval_challenge").len(), 1);
    assert_eq!(fx.audit("approval_decision").len(), 1);
    assert_eq!(fx.audit("ticket_consume").len(), 1);
    assert_eq!(fx.audit("approval_ticket_withheld").len(), 1);
}

/// Normal: a second, independent request for the same action gets its own challenge and its own
/// single execution; nothing from the first grant is reused.
fn normal_second_request_is_independent(fx: &Fixture, spec: &TierSpec) {
    let first = fx.approved_ticket("req-1", "task-1", OWNER, CallerKind::RemotePeer, spec);
    fx.attempt(fx.request(
        "req-1",
        "task-1",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        Some(&first),
    ))
    .expect("first executes");
    let second = fx.challenge_for("req-2", "task-2", OWNER, CallerKind::RemotePeer, spec);
    assert_ne!(second.challenge_id, first.challenge_id);
    let ticket2 = fx.local_approve(&second);
    assert_ne!(ticket2.ticket_id, first.ticket_id);
    assert_ne!(ticket2.nonce, first.nonce);
    fx.attempt(fx.request(
        "req-2",
        "task-2",
        OWNER,
        CallerKind::RemotePeer,
        spec,
        Some(&ticket2),
    ))
    .expect("second executes");
    assert_eq!(fx.exec(), 2);
    assert_eq!(fx.audit("ticket_consume").len(), 2);
    assert_eq!(fx.audit("approval_decision").len(), 2);
}

/// Negative: the bounded FIFO queue rejects the ninth pending challenge without executing.
fn negative_queue_full_never_executes(fx: &Fixture, spec: &TierSpec) {
    for i in 0..aether_core::protocol::approval::MAX_PENDING_APPROVALS_PER_DEVICE {
        let key = format!("req-q{i}");
        fx.challenge_for(&key, &key, OWNER, CallerKind::RemotePeer, spec);
    }
    let err = fx
        .attempt(fx.request(
            "req-q-overflow",
            "task-q-overflow",
            OWNER,
            CallerKind::RemotePeer,
            spec,
            None,
        ))
        .expect_err("queue full");
    assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
    assert!(err.challenge.is_none());
    assert_eq!(
        fx.gate.pending_count(),
        aether_core::protocol::approval::MAX_PENDING_APPROVALS_PER_DEVICE
    );
    assert_eq!(fx.audit("approval_queue_full").len(), 1);
    assert_eq!(fx.exec(), 0);
}

/// Negative: a remote peer cannot approve a challenge that the local Host owns.
fn negative_remote_cannot_approve_local_owned_challenge(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-local-owned",
        "task-local-owned",
        "local",
        CallerKind::LocalUser,
        spec,
    );
    for mode in [ApprovalMode::ApproveOnce, ApprovalMode::Deny] {
        let err = fx
            .gate
            .decide_for_peer(
                Fixture::decision(&ch, mode, ConfirmationChannel::PhysicalConfirm),
                ATTACKER,
            )
            .expect_err("remote peer is not the local owner");
        assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    }
    let err = fx
        .status(&ch, ATTACKER)
        .expect_err("remote cannot inspect a local challenge");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    assert_eq!(fx.gate.issued_ticket_count(), 0);
    assert_eq!(fx.exec(), 0);
}

/// Negative: an empty peer id and a mismatched status request id are rejected.
fn negative_empty_peer_and_status_mismatch(fx: &Fixture, spec: &TierSpec) {
    let ch = fx.challenge_for(
        "req-empty",
        "task-empty",
        OWNER,
        CallerKind::RemotePeer,
        spec,
    );
    let err = fx
        .gate
        .decide_for_peer(
            Fixture::decision(
                &ch,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "",
        )
        .expect_err("empty peer is never an owner");
    assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
    let err = fx
        .gate
        .query_status_for_peer(&ch.challenge_id, "req-other", OWNER)
        .expect_err("status request id must match");
    assert_eq!(err.code, HitlErrorCode::ApprovalExpired);
    let ok = fx
        .gate
        .query_status_for_peer(&ch.challenge_id, "", OWNER)
        .expect("empty request id is a wildcard");
    assert_eq!(ok.state, ApprovalState::Pending);
    assert_eq!(fx.gate.pending_count(), 1);
    assert_eq!(fx.exec(), 0);
}

type GateCase = fn(&Fixture, &TierSpec);

const NORMAL_CASES: &[(&str, GateCase)] = &[
    (
        "local_ticket_executes_exactly_once",
        normal_local_ticket_executes_exactly_once,
    ),
    (
        "remote_owner_state_only_then_host_bound_retry",
        normal_remote_owner_state_only_then_host_bound_retry,
    ),
    (
        "deny_and_owner_cancel_never_execute",
        normal_deny_and_owner_cancel_never_execute,
    ),
    (
        "status_lifecycle_reconciles",
        normal_status_lifecycle_reconciles,
    ),
    (
        "second_request_is_independent",
        normal_second_request_is_independent,
    ),
];

const NEGATIVE_CASES: &[(&str, GateCase)] = &[
    (
        "challenge_expires_at_tier_ttl",
        negative_challenge_expires_at_tier_ttl,
    ),
    ("ticket_expires_at_15s", negative_ticket_expires_at_15s),
    (
        "revocation_disarms_ticket",
        negative_revocation_disarms_ticket,
    ),
    (
        "remote_approval_injection",
        negative_remote_approval_injection,
    ),
    (
        "non_owner_cannot_decide_or_inspect",
        negative_non_owner_cannot_decide_or_inspect,
    ),
    (
        "voice_channel_never_approves",
        negative_voice_channel_never_approves,
    ),
    (
        "tampered_request_binding",
        negative_tampered_request_binding,
    ),
    ("forged_ticket_material", negative_forged_ticket_material),
    ("unverified_and_v1_peers", negative_unverified_and_v1_peers),
    (
        "audit_unavailable_at_challenge",
        negative_audit_unavailable_at_challenge,
    ),
    (
        "audit_unavailable_at_decision",
        negative_audit_unavailable_at_decision,
    ),
    (
        "audit_unavailable_at_consume",
        negative_audit_unavailable_at_consume,
    ),
    (
        "no_cache_retrigger_rechallenges",
        negative_no_cache_retrigger_rechallenges,
    ),
    (
        "decision_binding_and_fifo",
        negative_decision_binding_and_fifo,
    ),
    (
        "queue_full_never_executes",
        negative_queue_full_never_executes,
    ),
    (
        "remote_cannot_approve_local_owned_challenge",
        negative_remote_cannot_approve_local_owned_challenge,
    ),
    (
        "empty_peer_and_status_mismatch",
        negative_empty_peer_and_status_mismatch,
    ),
];

#[test]
fn hitl02_t2_t3_gate_matrix_normal_and_negative() {
    for spec in tier_specs() {
        assert!(
            NORMAL_CASES.len() + NEGATIVE_CASES.len() >= 20,
            "each tier needs >= 20 cases"
        );
        for (name, case) in NORMAL_CASES {
            let fx = Fixture::new(name);
            case(&fx, &spec);
            let consumed = fx.audit("ticket_consume").len();
            assert_eq!(
                consumed,
                fx.exec(),
                "{name} {:?}: every execution has one consume record",
                spec.tier
            );
            assert!(
                !fx.audit("approval_challenge").is_empty(),
                "{name}: challenge audited"
            );
            let chain = fx.logger.verify_chain().expect("audit chain result");
            assert!(chain.valid, "{name}: audit chain valid: {:?}", chain.error);
        }
        for (name, case) in NEGATIVE_CASES {
            let fx = Fixture::new(name);
            case(&fx, &spec);
            let chain = fx.logger.verify_chain().expect("audit chain result");
            assert!(chain.valid, "{name}: audit chain valid: {:?}", chain.error);
        }
    }
}

// ───────────────────────── hub-level cases (in-process AgentHubService) ─────────────────────────

/// Fake custom CLI that appends one line per invocation to `<id>.log` (loopback-only fixture).
fn write_fake_exec_cli(dir: &Path, id: &str) -> (LocalAgentConfig, PathBuf) {
    let log_path = dir.join(format!("{id}.log"));
    let script_dir = "d=${0%/*}; if [ \"$d\" = \"$0\" ]; then d=.; fi";
    let script_path = if cfg!(windows) {
        let p = dir.join(format!("{id}.cmd"));
        std::fs::write(
            &p,
            format!("@echo off\r\n>>\"%~dp0{id}.log\" echo %*\r\necho ECHO:%~1\r\n"),
        )
        .unwrap();
        p
    } else {
        let p = dir.join(id);
        std::fs::write(
            &p,
            format!("#!/bin/sh\n{script_dir}\necho \"$@\" >> \"$d/{id}.log\"\necho \"ECHO:$1\"\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    let cfg = LocalAgentConfig {
        id: id.to_string(),
        name: format!("Fake {id}"),
        description: format!("Fake custom CLI agent {id}"),
        adapter: LocalAgentAdapter::CustomCli,
        enabled: true,
        expose_to_peers: true,
        executable: script_path.to_string_lossy().to_string(),
        extra_args: vec!["{prompt}".to_string()],
        skills: vec!["echo".to_string()],
        auto_approve: false,
        ..Default::default()
    };
    (cfg, log_path)
}

fn exec_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|raw| raw.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// Hub with a fake `echo` agent and, optionally, a real audit logger. Without a logger the
/// hub's gate uses `new_without_audit_sink`, i.e. T2/T3 must fail closed with `-32008`.
fn make_hub(dir: &Path, with_audit: bool) -> Arc<AgentHubService> {
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let (agent, _) = write_fake_exec_cli(&dir.join("bin"), "echo");
    let mut cfg = DeskAppConfig {
        device_name: "Hitl02Host".into(),
        ..Default::default()
    };
    cfg.agent_hub.enabled = true;
    cfg.agent_hub.expose_to_peers = true;
    cfg.agent_hub.local_http_port = 0;
    cfg.agent_hub.agents = vec![agent];
    let logger = with_audit.then(|| AuditLogger::new(dir.join("audit.jsonl")));
    AgentHubService::new(
        "hitl02-host-endpoint".into(),
        &cfg,
        None,
        dir.join("artifacts"),
        logger,
    )
}

fn v2_request(
    request_id: &str,
    caller_peer: &str,
    method: &str,
    params: serde_json::Value,
    ticket: Option<ApprovalTicket>,
) -> AgentRpcRequestV2 {
    let body = serde_json::to_string(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": format!("rpc-{request_id}"),
        "method": method,
        "params": params
    }))
    .unwrap();
    let is_local = caller_peer == "local";
    AgentRpcRequestV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id: request_id.to_string(),
        agent_id: "echo".to_string(),
        jsonrpc_body: body,
        caller_peer: caller_peer.to_string(),
        caller_agent: None,
        caller_kind: if is_local {
            CallerKind::LocalUser
        } else {
            CallerKind::RemotePeer
        },
        trace_id: format!("trace-{request_id}"),
        hop_count: 0,
        approval_ticket: ticket,
        peer_supports_v2: true,
    }
}

fn hub_params(spec: &TierSpec) -> serde_json::Value {
    if spec.hub_method == "message/send" {
        message_send_params()
    } else {
        spec.params.clone()
    }
}

fn status_query(challenge_id: &str, request_id: &str) -> ApprovalStatusQuery {
    ApprovalStatusQuery {
        challenge_id: challenge_id.to_string(),
        request_id: request_id.to_string(),
    }
}

/// Per tier: the remote owner (even at approve tier) only ever sees state over the Hub status
/// path; approval is local; the identical retry executes exactly once through the Host-held
/// ticket; a second retry re-challenges; nothing else executes.
#[tokio::test]
async fn hitl02_hub_remote_owner_state_only_and_single_execution() {
    let specs = tier_specs();
    for spec in &specs {
        let dir = TempDir::new("hub-owner");
        let hub = make_hub(dir.path(), true);
        let exec_log = dir.path().join("bin/echo.log");
        hub.grant_access(OWNER, AccessTier::Dispatch, &["echo"]);

        let first = hub
            .on_agent_rpc_v2(v2_request(
                "req-own",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        assert_eq!(
            first.error_code,
            Some(HitlErrorCode::ApprovalRequired.code())
        );
        let challenge = first.challenge.expect("challenge");
        assert_eq!(challenge.risk_tier, spec.tier);

        let pending = hub
            .on_approval_status_for_peer(status_query(&challenge.challenge_id, "req-own"), OWNER);
        assert_eq!(pending.state, ApprovalState::Pending);
        assert!(pending.ticket.is_none());

        let approved = hub.on_approval_decision(ApprovalDecisionPayload {
            challenge_id: challenge.challenge_id.clone(),
            request_id: "req-own".into(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "host-user".into(),
            decided_at_unix_ms: T0,
            reason: None,
        });
        assert_eq!(approved.state, ApprovalState::Approved);
        let local_ticket = approved.ticket.expect("local decision mints the ticket");
        assert_eq!(local_ticket.caller_peer, OWNER);
        assert_eq!(exec_count(&exec_log), 0, "approval alone never executes");

        let remote_status = hub
            .on_approval_status_for_peer(status_query(&challenge.challenge_id, "req-own"), OWNER);
        assert_eq!(remote_status.state, ApprovalState::Approved);
        assert!(
            remote_status.ticket.is_none(),
            "remote owner never receives the ticket"
        );
        assert!(remote_status
            .message
            .as_deref()
            .unwrap_or("")
            .contains("local host"));
        let local_status = hub.on_approval_status(status_query(&challenge.challenge_id, "req-own"));
        assert_eq!(
            local_status.ticket.map(|t| t.ticket_id),
            Some(local_ticket.ticket_id)
        );
        assert_eq!(hub.approval_gate().issued_ticket_count(), 1);

        // Remote approval injection at approve tier on a second challenge.
        let second = hub
            .on_agent_rpc_v2(v2_request(
                "req-inject",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        let inject_challenge = second.challenge.expect("second challenge");
        hub.grant_access(OWNER, AccessTier::Approve, &["echo"]);
        for (mode, channel) in [
            (
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            (
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::VoiceHintOnly,
            ),
            (ApprovalMode::Deny, ConfirmationChannel::PhysicalConfirm),
        ] {
            let injected = hub.on_approval_decision_for_peer(
                ApprovalDecisionPayload {
                    challenge_id: inject_challenge.challenge_id.clone(),
                    request_id: "req-inject".into(),
                    mode,
                    channel,
                    approver_id: OWNER.into(),
                    decided_at_unix_ms: T0,
                    reason: None,
                },
                OWNER,
            );
            assert_eq!(
                injected.error_code,
                Some(HitlErrorCode::ApprovalBypassRejected.code()),
                "{mode:?}"
            );
            assert!(injected.ticket.is_none());
        }
        assert_eq!(
            hub.approval_gate().issued_ticket_count(),
            1,
            "injection mints nothing"
        );
        assert_eq!(
            hub.approval_gate().pending_count(),
            1,
            "injected challenge stays pending"
        );
        hub.cancel_approval_by_task("req-inject")
            .expect("disarm injected challenge");

        // Identical retry: executes exactly once via the Host-held ticket.
        let executed = hub
            .on_agent_rpc_v2(v2_request(
                "req-own",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        assert_ne!(
            executed.error_code,
            Some(HitlErrorCode::ApprovalRequired.code())
        );
        assert_ne!(
            executed.error_code,
            Some(HitlErrorCode::ApprovalBypassRejected.code())
        );
        assert_eq!(
            hub.approval_gate().issued_ticket_count(),
            0,
            "Host-held ticket consumed"
        );
        let consumes = hub
            .audit_logger()
            .expect("audit logger")
            .read_all_v2()
            .unwrap()
            .0
            .into_iter()
            .filter(|e| e.action == "ticket_consume")
            .count();
        assert_eq!(consumes, 1, "exactly one consume record");
        // T2 (`message/send`) runs the fake CLI exactly once. T3 (`workspace.delete_file`) has no
        // executor on the fake CLI agent, so "executed once" is the single post-gate dispatch.
        if spec.hub_method == "message/send" {
            assert!(executed.ok, "T2 retry executes: {executed:?}");
            assert_eq!(exec_count(&exec_log), 1, "T2 executes exactly once");
        } else {
            assert_eq!(
                executed.error_code,
                Some(-32601),
                "post-gate dispatch reaches the executor once: {executed:?}"
            );
        }

        // Second retry: fresh challenge, never a second execution.
        let again = hub
            .on_agent_rpc_v2(v2_request(
                "req-own",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        assert_eq!(
            again.error_code,
            Some(HitlErrorCode::ApprovalRequired.code())
        );
        let consumes_after = hub
            .audit_logger()
            .unwrap()
            .read_all_v2()
            .unwrap()
            .0
            .into_iter()
            .filter(|e| e.action == "ticket_consume")
            .count();
        assert_eq!(consumes_after, 1);
        assert_eq!(
            exec_count(&exec_log),
            usize::from(spec.hub_method == "message/send")
        );

        // Audit reconciliation.
        let entries = hub.audit_logger().unwrap().read_all_v2().unwrap().0;
        let count = |action: &str| entries.iter().filter(|e| e.action == action).count();
        assert_eq!(count("approval_ticket_withheld"), 1);
        assert_eq!(count("approval_decision"), 1);
        assert_eq!(
            count("approval_decision_rejected"),
            0,
            "hub layer rejects remote approvals before the gate"
        );
        // The Hub-level guard records every injected remote decision as a denied audit entry.
        let hub_audit =
            aether_core::audit::read_recent_audit_entries(&dir.path().join("audit.jsonl"), 300);
        assert_eq!(
            hub_audit
                .iter()
                .filter(|e| e.action == "agent_hub_approval_decision_denied"
                    && e.detail.contains("remote peer may only deny or cancel"))
                .count(),
            3
        );
        assert_eq!(count("approval_challenge"), 3);
        assert_eq!(count("ticket_consume"), 1);
    }
}

/// Per tier and caller (local and remote): with no audit sink the Hub fails closed with
/// `-32008`; no challenge is queued and the agent is never launched.
#[tokio::test]
async fn hitl02_hub_without_audit_sink_fails_closed_with_zero_execution() {
    for spec in tier_specs() {
        let dir = TempDir::new("hub-noaudit");
        let hub = make_hub(dir.path(), false);
        let exec_log = dir.path().join("bin/echo.log");
        hub.grant_access(OWNER, AccessTier::Approve, &["echo"]);
        for caller in ["local", OWNER] {
            let resp = hub
                .on_agent_rpc_v2(v2_request(
                    &format!("req-{}", caller),
                    caller,
                    spec.hub_method,
                    hub_params(&spec),
                    None,
                ))
                .await;
            assert_eq!(
                resp.error_code,
                Some(HitlErrorCode::AuditSinkUnavailable.code()),
                "{:?}",
                spec.tier
            );
            assert!(resp.challenge.is_none());
            assert!(!resp.ok);
        }
        assert_eq!(hub.approval_gate().pending_count(), 0);
        assert_eq!(hub.approval_gate().issued_ticket_count(), 0);
        assert_eq!(exec_count(&exec_log), 0, "agent never launched");
    }
}

/// Revoking the caller between approval and retry denies the retry with zero execution; the
/// Host-held ticket is never consumed by a revoked caller.
#[tokio::test]
async fn hitl02_hub_revoked_caller_cannot_redeem_host_held_ticket() {
    let specs = tier_specs();
    for spec in &specs {
        let dir = TempDir::new("hub-revoke");
        let hub = make_hub(dir.path(), true);
        let exec_log = dir.path().join("bin/echo.log");
        hub.grant_access(OWNER, AccessTier::Dispatch, &["echo"]);
        let first = hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        let challenge = first.challenge.expect("challenge");
        let approved = hub.on_approval_decision(ApprovalDecisionPayload {
            challenge_id: challenge.challenge_id.clone(),
            request_id: "req-revoke".into(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "host-user".into(),
            decided_at_unix_ms: T0,
            reason: None,
        });
        assert_eq!(approved.state, ApprovalState::Approved);
        assert!(hub.revoke_access(OWNER));
        let denied = hub
            .on_agent_rpc_v2(v2_request(
                "req-revoke",
                OWNER,
                spec.hub_method,
                hub_params(spec),
                None,
            ))
            .await;
        assert_eq!(
            denied.error_code,
            Some(HitlErrorCode::ApprovalDenied.code())
        );
        assert_eq!(
            hub.approval_gate().issued_ticket_count(),
            1,
            "revoked caller never consumes the ticket"
        );
        assert_eq!(exec_count(&exec_log), 0);
        let status = hub.on_approval_status_for_peer(
            status_query(&challenge.challenge_id, "req-revoke"),
            OWNER,
        );
        assert_eq!(status.state, ApprovalState::Denied);
        assert!(status.ticket.is_none());
    }
}
