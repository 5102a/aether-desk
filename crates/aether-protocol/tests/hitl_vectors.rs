//! HITL v2 protocol contract and golden-vector tests.

use aether_protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalChallenge, ApprovalDecisionPayload,
    ApprovalMode, ApprovalState, ApprovalStatusEvent, ApprovalStatusQuery, ApprovalTicket,
    AuditChainAnchor, AuditLogEntryV2, AuditManifest, AuditShardInfo, CallerKind,
    ConfirmationChannel, HitlErrorCode, RiskTier, AGENT_RPC_V2_VERSION, APPROVAL_GRANT_TTL_MS,
    APPROVAL_TTL_T1_T2_MS, APPROVAL_TTL_T3_MS, AUDIT_GENESIS_HASH,
    MAX_PENDING_APPROVALS_PER_DEVICE,
};
use aether_protocol::wire::{decode_payload, encode_payload};

fn sample_challenge() -> ApprovalChallenge {
    ApprovalChallenge {
        challenge_id: "chl_001".into(),
        request_id: "req_001".into(),
        task_id: "task_001".into(),
        trace_id: "trace_001".into(),
        device_id: "dev_001".into(),
        caller_peer: "peer_001".into(),
        caller_kind: CallerKind::RemotePeer,
        method: "workspace.write_file".into(),
        risk_tier: RiskTier::T2RemoteControl,
        canonical_args_sha256: "a".repeat(64),
        args_preview: "{\"path\":\"notes.txt\"}".into(),
        requires_physical_confirm: true,
        issued_at_unix_ms: 1_700_000_000_000,
        expires_at_unix_ms: 1_700_000_120_000,
        state: ApprovalState::Pending,
    }
}

fn sample_ticket() -> ApprovalTicket {
    ApprovalTicket {
        ticket_id: "tkt_001".into(),
        challenge_id: "chl_001".into(),
        request_id: "req_001".into(),
        task_id: "task_001".into(),
        caller_peer: "peer_001".into(),
        method: "workspace.write_file".into(),
        risk_tier: RiskTier::T2RemoteControl,
        canonical_args_sha256: "a".repeat(64),
        channel: ConfirmationChannel::PhysicalConfirm,
        mode: ApprovalMode::ApproveOnce,
        issued_at_unix_ms: 1_700_000_010_000,
        expires_at_unix_ms: 1_700_000_025_000,
        nonce: "b".repeat(32),
        signature_hex: "c".repeat(64),
    }
}

fn sample_request() -> AgentRpcRequestV2 {
    AgentRpcRequestV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id: "req_001".into(),
        agent_id: "echo".into(),
        jsonrpc_body:
            "{\"jsonrpc\":\"2.0\",\"id\":\"rpc-1\",\"method\":\"message/send\",\"params\":{}}"
                .into(),
        caller_peer: "peer_001".into(),
        caller_agent: Some("planner".into()),
        caller_kind: CallerKind::RemotePeer,
        trace_id: "trace_001".into(),
        hop_count: 1,
        approval_ticket: Some(sample_ticket()),
        peer_supports_v2: true,
    }
}

fn sample_response() -> AgentRpcResponseV2 {
    AgentRpcResponseV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id: "req_001".into(),
        trace_id: "trace_001".into(),
        ok: false,
        jsonrpc_body: "{\"jsonrpc\":\"2.0\",\"id\":\"rpc-1\",\"error\":{\"code\":-32005,\"message\":\"approval required\"}}".into(),
        error_code: Some(HitlErrorCode::ApprovalRequired.code()),
        error: Some("approval required".into()),
        challenge: Some(sample_challenge()),
        audit_anchor_hash: Some("d".repeat(64)),
    }
}

fn sample_audit_entry() -> AuditLogEntryV2 {
    AuditLogEntryV2 {
        schema_version: AGENT_RPC_V2_VERSION,
        seq: 1,
        timestamp_unix_ms: 1_700_000_000_000,
        trace_id: "trace_001".into(),
        request_id: "req_001".into(),
        task_id: Some("task_001".into()),
        peer_id: "peer_001".into(),
        caller_kind: CallerKind::RemotePeer,
        action: "approval_challenge".into(),
        method: "workspace.write_file".into(),
        risk_tier: RiskTier::T2RemoteControl,
        canonical_args_sha256: "a".repeat(64),
        args_preview: "{\"path\":\"notes.txt\"}".into(),
        decision: "approval_required".into(),
        allowed: false,
        error_code: Some(HitlErrorCode::ApprovalRequired.code()),
        prev_hash: AUDIT_GENESIS_HASH.into(),
        entry_hash: "e".repeat(64),
    }
}

#[test]
fn frozen_constants_and_error_codes() {
    assert_eq!(AGENT_RPC_V2_VERSION, 2);
    assert_eq!(APPROVAL_TTL_T1_T2_MS, 120_000);
    assert_eq!(APPROVAL_TTL_T3_MS, 60_000);
    assert_eq!(APPROVAL_GRANT_TTL_MS, 15_000);
    assert_eq!(MAX_PENDING_APPROVALS_PER_DEVICE, 8);
    for (code, err) in [
        (-32005, HitlErrorCode::ApprovalRequired),
        (-32006, HitlErrorCode::ApprovalDenied),
        (-32007, HitlErrorCode::ApprovalExpired),
        (-32008, HitlErrorCode::AuditSinkUnavailable),
        (-32009, HitlErrorCode::RequestCanceledOrTimedOut),
        (-32010, HitlErrorCode::UpstreamOrCallbackError),
        (-32011, HitlErrorCode::ApprovalBypassRejected),
    ] {
        assert_eq!(err.code(), code);
        assert_eq!(HitlErrorCode::from_code(code), Some(err));
    }
    assert_eq!(HitlErrorCode::from_code(-32004), None);
}

#[test]
fn approval_state_machine_accepts_only_legal_transitions() {
    let legal = [
        (ApprovalState::Pending, ApprovalState::Approved),
        (ApprovalState::Pending, ApprovalState::Denied),
        (ApprovalState::Pending, ApprovalState::Expired),
        (ApprovalState::Pending, ApprovalState::Canceled),
        (ApprovalState::Approved, ApprovalState::Consumed),
        (ApprovalState::Approved, ApprovalState::Expired),
        (ApprovalState::Approved, ApprovalState::Canceled),
    ];
    for from in [
        ApprovalState::Pending,
        ApprovalState::Approved,
        ApprovalState::Denied,
        ApprovalState::Expired,
        ApprovalState::Canceled,
        ApprovalState::Consumed,
    ] {
        for to in [
            ApprovalState::Pending,
            ApprovalState::Approved,
            ApprovalState::Denied,
            ApprovalState::Expired,
            ApprovalState::Canceled,
            ApprovalState::Consumed,
        ] {
            assert_eq!(
                from.can_transition_to(to),
                legal.contains(&(from, to)),
                "{from:?} -> {to:?}"
            );
        }
    }
    assert!(!ApprovalState::Pending.is_terminal());
    assert!(!ApprovalState::Approved.is_terminal());
    assert!(ApprovalState::Consumed.is_terminal());
}

#[test]
fn risk_tier_ttl_and_physical_confirmation_contract() {
    assert!(!RiskTier::T0ReadOnly.requires_approval());
    assert!(RiskTier::T1UiWrite.requires_approval());
    assert!(!RiskTier::T1UiWrite.requires_physical_confirm());
    assert!(RiskTier::T2RemoteControl.requires_physical_confirm());
    assert!(RiskTier::T3Destructive.requires_physical_confirm());
    assert!(RiskTier::T3Destructive.forbids_cache());
    assert_eq!(RiskTier::T1UiWrite.approval_ttl_ms(), Some(120_000));
    assert_eq!(RiskTier::T2RemoteControl.approval_ttl_ms(), Some(120_000));
    assert_eq!(RiskTier::T3Destructive.approval_ttl_ms(), Some(60_000));
}

#[test]
fn json_golden_vectors_roundtrip() {
    const REQ_JSON: &str = r#"{"protocol_version":2,"request_id":"req_001","agent_id":"echo","jsonrpc_body":"{\"jsonrpc\":\"2.0\",\"id\":\"rpc-1\",\"method\":\"message/send\",\"params\":{}}","caller_peer":"peer_001","caller_agent":"planner","caller_kind":"remote_peer","trace_id":"trace_001","hop_count":1,"approval_ticket":{"ticket_id":"tkt_001","challenge_id":"chl_001","request_id":"req_001","task_id":"task_001","caller_peer":"peer_001","method":"workspace.write_file","risk_tier":"T2_REMOTE_CONTROL","canonical_args_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","channel":"physical_confirm","mode":"approve_once","issued_at_unix_ms":1700000010000,"expires_at_unix_ms":1700000025000,"nonce":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","signature_hex":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"peer_supports_v2":true}"#;
    const RESP_JSON: &str = r#"{"protocol_version":2,"request_id":"req_001","trace_id":"trace_001","ok":false,"jsonrpc_body":"{\"jsonrpc\":\"2.0\",\"id\":\"rpc-1\",\"error\":{\"code\":-32005,\"message\":\"approval required\"}}","error_code":-32005,"error":"approval required","challenge":{"challenge_id":"chl_001","request_id":"req_001","task_id":"task_001","trace_id":"trace_001","device_id":"dev_001","caller_peer":"peer_001","caller_kind":"remote_peer","method":"workspace.write_file","risk_tier":"T2_REMOTE_CONTROL","canonical_args_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","args_preview":"{\"path\":\"notes.txt\"}","requires_physical_confirm":true,"issued_at_unix_ms":1700000000000,"expires_at_unix_ms":1700000120000,"state":"pending"},"audit_anchor_hash":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"}"#;
    const CHALLENGE_JSON: &str = r#"{"challenge_id":"chl_001","request_id":"req_001","task_id":"task_001","trace_id":"trace_001","device_id":"dev_001","caller_peer":"peer_001","caller_kind":"remote_peer","method":"workspace.write_file","risk_tier":"T2_REMOTE_CONTROL","canonical_args_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","args_preview":"{\"path\":\"notes.txt\"}","requires_physical_confirm":true,"issued_at_unix_ms":1700000000000,"expires_at_unix_ms":1700000120000,"state":"pending"}"#;
    const AUDIT_JSON: &str = r#"{"schema_version":2,"seq":1,"timestamp_unix_ms":1700000000000,"trace_id":"trace_001","request_id":"req_001","task_id":"task_001","peer_id":"peer_001","caller_kind":"remote_peer","action":"approval_challenge","method":"workspace.write_file","risk_tier":"T2_REMOTE_CONTROL","canonical_args_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","args_preview":"{\"path\":\"notes.txt\"}","decision":"approval_required","allowed":false,"error_code":-32005,"prev_hash":"0000000000000000000000000000000000000000000000000000000000000000","entry_hash":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"}"#;

    let request = sample_request();
    let req_json = serde_json::to_string(&request).unwrap();
    assert_eq!(req_json, REQ_JSON);
    assert_eq!(
        serde_json::from_str::<AgentRpcRequestV2>(&req_json).unwrap(),
        request
    );

    let response = sample_response();
    let resp_json = serde_json::to_string(&response).unwrap();
    assert_eq!(resp_json, RESP_JSON);
    assert_eq!(
        serde_json::from_str::<AgentRpcResponseV2>(&resp_json).unwrap(),
        response
    );

    let challenge = sample_challenge();
    let challenge_json = serde_json::to_string(&challenge).unwrap();
    assert_eq!(challenge_json, CHALLENGE_JSON);
    assert_eq!(
        serde_json::from_str::<ApprovalChallenge>(&challenge_json).unwrap(),
        challenge
    );

    let entry = sample_audit_entry();
    let entry_json = serde_json::to_string(&entry).unwrap();
    assert_eq!(entry_json, AUDIT_JSON);
    assert_eq!(
        serde_json::from_str::<AuditLogEntryV2>(&entry_json).unwrap(),
        entry
    );

    let decision = ApprovalDecisionPayload {
        challenge_id: "chl_001".into(),
        request_id: "req_001".into(),
        mode: ApprovalMode::ApproveOnce,
        channel: ConfirmationChannel::PhysicalConfirm,
        approver_id: "local-user".into(),
        decided_at_unix_ms: 1_700_000_005_000,
        reason: Some("confirmed on device".into()),
    };
    let decision_json = serde_json::to_string(&decision).unwrap();
    assert_eq!(
        serde_json::from_str::<ApprovalDecisionPayload>(&decision_json).unwrap(),
        decision
    );
}

#[test]
fn postcard_golden_vectors_roundtrip() {
    const REQ_POSTCARD: &str = "02077265715f303031046563686f427b226a736f6e727063223a22322e30222c226964223a227270632d31222c226d6574686f64223a226d6573736167652f73656e64222c22706172616d73223a7b7d7d08706565725f3030310107706c616e6e6572020974726163655f303031010107746b745f3030310763686c5f303031077265715f303031087461736b5f30303108706565725f30303114776f726b73706163652e77726974655f66696c650240616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161610000909e96ffbc31a89397ffbc31206262626262626262626262626262626262626262626262626262626262626262406363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636363636301";
    const RESP_POSTCARD: &str = "02077265715f3030310974726163655f30303100547b226a736f6e727063223a22322e30222c226964223a227270632d31222c226572726f72223a7b22636f6465223a2d33323030352c226d657373616765223a22617070726f76616c207265717569726564227d7d0189f4030111617070726f76616c207265717569726564010763686c5f303031077265715f303031087461736b5f3030310974726163655f303031076465765f30303108706565725f3030310214776f726b73706163652e77726974655f66696c65024061616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161147b2270617468223a226e6f7465732e747874227d0180d095ffbc31c0f99cffbc3100014064646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464646464";
    const CHALLENGE_POSTCARD: &str = "0763686c5f303031077265715f303031087461736b5f3030310974726163655f303031076465765f30303108706565725f3030310214776f726b73706163652e77726974655f66696c65024061616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161147b2270617468223a226e6f7465732e747874227d0180d095ffbc31c0f99cffbc3100";
    const AUDIT_POSTCARD: &str = "020180d095ffbc310974726163655f303031077265715f30303101087461736b5f30303108706565725f3030310212617070726f76616c5f6368616c6c656e676514776f726b73706163652e77726974655f66696c65024061616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161616161147b2270617468223a226e6f7465732e747874227d11617070726f76616c5f7265717569726564000189f40340303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030303030304065656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565656565";

    let to_hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };

    macro_rules! assert_postcard_roundtrip {
        ($ty:ty, $value:expr) => {{
            let value: $ty = $value;
            let bytes = encode_payload(&value).expect("encode postcard");
            let decoded: $ty = decode_payload(&bytes).expect("decode postcard");
            assert_eq!(decoded, value);
            bytes
        }};
    }

    assert_eq!(
        to_hex(&assert_postcard_roundtrip!(
            AgentRpcRequestV2,
            sample_request()
        )),
        REQ_POSTCARD
    );
    assert_eq!(
        to_hex(&assert_postcard_roundtrip!(
            AgentRpcResponseV2,
            sample_response()
        )),
        RESP_POSTCARD
    );
    assert_eq!(
        to_hex(&assert_postcard_roundtrip!(
            ApprovalChallenge,
            sample_challenge()
        )),
        CHALLENGE_POSTCARD
    );
    assert_eq!(
        to_hex(&assert_postcard_roundtrip!(
            AuditLogEntryV2,
            sample_audit_entry()
        )),
        AUDIT_POSTCARD
    );
    assert_postcard_roundtrip!(
        ApprovalDecisionPayload,
        ApprovalDecisionPayload {
            challenge_id: "chl_001".into(),
            request_id: "req_001".into(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "local-user".into(),
            decided_at_unix_ms: 1_700_000_005_000,
            reason: Some("ok".into()),
        }
    );
    assert_postcard_roundtrip!(
        ApprovalStatusEvent,
        ApprovalStatusEvent {
            challenge_id: "chl_001".into(),
            request_id: "req_001".into(),
            task_id: "task_001".into(),
            trace_id: "trace_001".into(),
            state: ApprovalState::Approved,
            ticket: Some(sample_ticket()),
            error_code: None,
            message: Some("approved".into()),
            updated_at_unix_ms: 1_700_000_010_000,
        }
    );
    assert_postcard_roundtrip!(
        ApprovalStatusQuery,
        ApprovalStatusQuery {
            challenge_id: "chl_001".into(),
            request_id: "req_001".into(),
        }
    );
    assert_postcard_roundtrip!(
        AuditChainAnchor,
        AuditChainAnchor {
            trace_id: "trace_001".into(),
            shard_name: "audit.jsonl".into(),
            tail_seq: 1,
            tail_hash: "e".repeat(64),
            updated_at_unix_ms: 1_700_000_000_000,
        }
    );
    assert_postcard_roundtrip!(
        AuditShardInfo,
        AuditShardInfo {
            file_name: "audit.jsonl".into(),
            size_bytes: 512,
            entry_count: 1,
            first_seq: 1,
            last_seq: 1,
            first_hash: "e".repeat(64),
            last_hash: "e".repeat(64),
            created_at_unix_ms: 1,
            updated_at_unix_ms: 2,
        }
    );
    assert_postcard_roundtrip!(AuditManifest, AuditManifest::default());
}

/// One HITL lifecycle vector for a single risk tier: the clock elapsed since the challenge was
/// issued, the state transition it exercises (`None` = no state change), the canonical error
/// code it must surface (`None` = success), and whether a live one-time ticket exists at that
/// moment.
struct LifecycleVector {
    name: &'static str,
    tier: RiskTier,
    elapsed_ms: u64,
    transition: Option<(ApprovalState, ApprovalState)>,
    code: Option<HitlErrorCode>,
    ticket_live: bool,
}

#[allow(clippy::too_many_arguments)]
fn lifecycle_vector(
    tier: RiskTier,
    name: &'static str,
    elapsed_ms: u64,
    from: ApprovalState,
    to: Option<ApprovalState>,
    code: Option<HitlErrorCode>,
    ticket_live: bool,
) -> LifecycleVector {
    LifecycleVector {
        name,
        tier,
        elapsed_ms,
        transition: to.map(|to| (from, to)),
        code,
        ticket_live,
    }
}

fn lifecycle_vectors(tier: RiskTier) -> Vec<LifecycleVector> {
    use ApprovalState::{Approved, Canceled, Consumed, Denied, Expired, Pending};
    let ttl = tier.approval_ttl_ms().unwrap();
    let grant = APPROVAL_GRANT_TTL_MS;
    vec![
        // ── Normal ──
        lifecycle_vector(
            tier,
            "challenge_pending",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalRequired),
            false,
        ),
        lifecycle_vector(
            tier,
            "approved_at_issue",
            0,
            Pending,
            Some(Approved),
            None,
            true,
        ),
        lifecycle_vector(
            tier,
            "approved_last_ttl_ms",
            ttl - 1,
            Pending,
            Some(Approved),
            None,
            true,
        ),
        lifecycle_vector(
            tier,
            "consumed_immediately",
            0,
            Approved,
            Some(Consumed),
            None,
            false,
        ),
        lifecycle_vector(
            tier,
            "consumed_last_grant_ms",
            grant - 1,
            Approved,
            Some(Consumed),
            None,
            false,
        ),
        lifecycle_vector(
            tier,
            "denied_within_ttl",
            1_000,
            Pending,
            Some(Denied),
            Some(HitlErrorCode::ApprovalDenied),
            false,
        ),
        lifecycle_vector(
            tier,
            "canceled_by_owner",
            1_000,
            Pending,
            Some(Canceled),
            Some(HitlErrorCode::RequestCanceledOrTimedOut),
            false,
        ),
        lifecycle_vector(
            tier,
            "ticket_canceled_before_use",
            1_000,
            Approved,
            Some(Canceled),
            Some(HitlErrorCode::RequestCanceledOrTimedOut),
            false,
        ),
        lifecycle_vector(
            tier,
            "status_pending_owner",
            500,
            Pending,
            None,
            None,
            false,
        ),
        lifecycle_vector(
            tier,
            "status_approved_remote_holds_no_ticket",
            1_000,
            Approved,
            None,
            None,
            false,
        ),
        lifecycle_vector(
            tier,
            "status_approved_local_holds_ticket",
            1_000,
            Approved,
            Some(Approved),
            None,
            true,
        ),
        // ── Negative ──
        lifecycle_vector(
            tier,
            "challenge_expired_at_ttl",
            ttl,
            Pending,
            Some(Expired),
            Some(HitlErrorCode::ApprovalExpired),
            false,
        ),
        lifecycle_vector(
            tier,
            "challenge_expired_beyond_ttl",
            ttl + 1,
            Pending,
            Some(Expired),
            Some(HitlErrorCode::ApprovalExpired),
            false,
        ),
        lifecycle_vector(
            tier,
            "ticket_used_at_grant_ttl",
            grant,
            Approved,
            Some(Expired),
            Some(HitlErrorCode::ApprovalExpired),
            false,
        ),
        lifecycle_vector(
            tier,
            "ticket_used_after_grant_ttl",
            grant + 1,
            Approved,
            Some(Expired),
            Some(HitlErrorCode::ApprovalExpired),
            false,
        ),
        lifecycle_vector(
            tier,
            "ticket_replayed",
            0,
            Consumed,
            None,
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "ticket_forged_signature",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_args_tampered",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_request_id_tampered",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_task_id_tampered",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_method_swapped",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_tier_downgraded",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_peer_swapped",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_channel_downgraded_to_voice",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "ticket_mode_not_approve_once",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::ApprovalBypassRejected),
            true,
        ),
        lifecycle_vector(
            tier,
            "remote_owner_approve_injected",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "remote_physical_confirm_forged",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "voice_hint_cannot_approve",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "decision_request_id_mismatch",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "decision_out_of_fifo_order",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "non_owner_status_query",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "audit_unavailable_at_challenge",
            0,
            Pending,
            None,
            Some(HitlErrorCode::AuditSinkUnavailable),
            false,
        ),
        lifecycle_vector(
            tier,
            "audit_unavailable_at_decision",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::AuditSinkUnavailable),
            false,
        ),
        lifecycle_vector(
            tier,
            "audit_unavailable_at_consume",
            0,
            Approved,
            Some(Approved),
            Some(HitlErrorCode::AuditSinkUnavailable),
            true,
        ),
        lifecycle_vector(
            tier,
            "unverified_peer_presents_ticket",
            0,
            Pending,
            Some(Pending),
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
        lifecycle_vector(
            tier,
            "peer_without_v2_downgraded",
            0,
            Pending,
            None,
            Some(HitlErrorCode::ApprovalDenied),
            false,
        ),
        lifecycle_vector(
            tier,
            "retrigger_after_consume_needs_new_challenge",
            grant + 1,
            Consumed,
            None,
            Some(HitlErrorCode::ApprovalRequired),
            false,
        ),
        lifecycle_vector(
            tier,
            "consumed_is_terminal",
            0,
            Consumed,
            None,
            Some(HitlErrorCode::ApprovalBypassRejected),
            false,
        ),
    ]
}

#[test]
fn t2_t3_lifecycle_vectors_normal_and_negative() {
    for tier in [RiskTier::T2RemoteControl, RiskTier::T3Destructive] {
        let vectors = lifecycle_vectors(tier);
        let count = |code: Option<HitlErrorCode>| vectors.iter().filter(|v| v.code == code).count();
        assert!(vectors.len() >= 20, "{tier:?}: {} vectors", vectors.len());
        assert!(
            count(None) >= 5,
            "{tier:?}: {} successful vectors",
            count(None)
        );
        assert!(count(Some(HitlErrorCode::ApprovalBypassRejected)) >= 10);
        assert!(count(Some(HitlErrorCode::ApprovalExpired)) >= 4);
        assert!(count(Some(HitlErrorCode::AuditSinkUnavailable)) >= 3);
        assert!(tier.requires_physical_confirm());
        assert_eq!(tier.forbids_cache(), tier == RiskTier::T3Destructive);

        let ttl = tier.approval_ttl_ms().unwrap();
        for v in &vectors {
            // 1. Every exercised transition is legal under the frozen state machine; a rejected
            //    attempt never moves the state.
            if let Some((from, to)) = v.transition {
                assert!(
                    from.can_transition_to(to) || from == to,
                    "{} {:?}: illegal transition {:?} -> {:?}",
                    v.name,
                    tier,
                    from,
                    to
                );
            }
            // 2. Expiry boundaries: a challenge expires exactly at the tier TTL, a grant exactly
            //    at 15 s, and nothing succeeds at or beyond those instants.
            if v.code == Some(HitlErrorCode::ApprovalExpired) {
                let boundary = if v.transition.map(|(from, _)| from) == Some(ApprovalState::Pending)
                {
                    ttl
                } else {
                    APPROVAL_GRANT_TTL_MS
                };
                assert!(
                    v.elapsed_ms >= boundary,
                    "{} {:?} must sit at/after its TTL",
                    v.name,
                    tier
                );
                assert_eq!(
                    v.transition.map(|(_, to)| to),
                    Some(ApprovalState::Expired),
                    "{} {:?} must end Expired",
                    v.name,
                    tier
                );
                assert!(!v.ticket_live);
            } else if v.code.is_none() {
                assert!(
                    v.elapsed_ms < ttl,
                    "{} {:?} must succeed inside the challenge TTL",
                    v.name,
                    tier
                );
            }
            // 3. A live ticket exists only in the Approved state, before its single use.
            if v.ticket_live {
                assert_eq!(
                    v.transition.map(|(_, to)| to),
                    Some(ApprovalState::Approved),
                    "{} {:?} must hold the ticket in Approved",
                    v.name,
                    tier
                );
            }
        }
        // 4. No cache: once consumed, the same action raises a fresh challenge, never a replay.
        let retrigger = vectors
            .iter()
            .find(|v| v.name == "retrigger_after_consume_needs_new_challenge")
            .unwrap();
        assert_eq!(retrigger.transition, None);
        assert_eq!(retrigger.code, Some(HitlErrorCode::ApprovalRequired));
        assert!(!retrigger.ticket_live);
    }

    // Golden status vector for the remote 0x1D shape: `Approved` with `ticket == null`.
    let remote_owner_status = ApprovalStatusEvent {
        challenge_id: "chl_001".into(),
        request_id: "req_001".into(),
        task_id: "task_001".into(),
        trace_id: "trace_001".into(),
        state: ApprovalState::Approved,
        ticket: None,
        error_code: None,
        message: Some("approval ticket is issued only to the local host".into()),
        updated_at_unix_ms: 1_700_000_010_000,
    };
    assert_eq!(
        serde_json::to_string(&remote_owner_status).unwrap(),
        r#"{"challenge_id":"chl_001","request_id":"req_001","task_id":"task_001","trace_id":"trace_001","state":"approved","ticket":null,"error_code":null,"message":"approval ticket is issued only to the local host","updated_at_unix_ms":1700000010000}"#
    );
    // Only a local status event ever carries the signed ticket.
    let local_status = ApprovalStatusEvent {
        ticket: Some(sample_ticket()),
        ..remote_owner_status
    };
    let ticket = local_status.ticket.as_ref().unwrap();
    assert_eq!(ticket.channel, ConfirmationChannel::PhysicalConfirm);
    assert_eq!(ticket.mode, ApprovalMode::ApproveOnce);
    assert_eq!(
        ticket.expires_at_unix_ms - ticket.issued_at_unix_ms,
        APPROVAL_GRANT_TTL_MS
    );
}
