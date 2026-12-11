//! Pure-Rust SDDL helpers for granting minimal zero-UAC `Start`/`Stop`/`Query` rights
//! on Windows `AetherDeskService` to the specific installing user's SID.

/// Standard Windows SDDL service rights allowing a specific user to query, start, stop,
/// and interrogate `AetherDeskService` without UAC on future updates, while explicitly
/// excluding `DC` (ChangeConfig), `SD` (Delete), `WD` (WriteDac), and `WO` (WriteOwner).
pub const USER_SERVICE_CONTROL_RIGHTS: &str = "CCLCRPWPDTLORC";

/// Idempotently append an allow ACE granting `USER_SERVICE_CONTROL_RIGHTS` to `user_sid`
/// inside the `D:` (DACL) section of an existing Windows SDDL string.
///
/// Preserves all existing ACEs (e.g. `SY`, `BA`, `IU`, `SU`) and any trailing `S:` (SACL)
/// section. Returns the original string unchanged if `user_sid` is invalid or already granted.
pub fn append_user_service_control_ace_to_sddl(sddl: &str, user_sid: &str) -> String {
    let sid = user_sid.trim();
    if sid.is_empty() || !sid.starts_with("S-1-") || sid.contains(['(', ')', ';', ' ']) {
        return sddl.to_string();
    }

    let ace = format!("(A;;{USER_SERVICE_CONTROL_RIGHTS};;;{sid})");
    if sddl
        .to_ascii_uppercase()
        .contains(&ace.to_ascii_uppercase())
    {
        return sddl.to_string();
    }

    if let Some(d_idx) = find_sddl_section(sddl, "D:") {
        let rest = &sddl[d_idx + 2..];
        let insert_at = find_sddl_section(rest, "S:")
            .map(|s_off| d_idx + 2 + s_off)
            .unwrap_or(sddl.len());
        let mut out = String::with_capacity(sddl.len() + ace.len());
        out.push_str(&sddl[..insert_at]);
        out.push_str(&ace);
        out.push_str(&sddl[insert_at..]);
        out
    } else if let Some(s_idx) = find_sddl_section(sddl, "S:") {
        let mut out = String::with_capacity(sddl.len() + ace.len() + 2);
        out.push_str(&sddl[..s_idx]);
        out.push_str("D:");
        out.push_str(&ace);
        out.push_str(&sddl[s_idx..]);
        out
    } else {
        format!("{sddl}D:{ace}")
    }
}

/// Find a top-level SDDL section header (`"D:"` or `"S:"`) outside parenthesized ACE clauses.
fn find_sddl_section(sddl: &str, header: &str) -> Option<usize> {
    let bytes = sddl.as_bytes();
    let needle = header.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && &bytes[i..i + needle.len()] == needle => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_user_control_ace_to_standard_service_dacl() {
        let base = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)";
        let sid = "S-1-5-21-123456789-987654321-111111111-1001";
        let updated = append_user_service_control_ace_to_sddl(base, sid);
        assert_eq!(
            updated,
            format!("{base}(A;;{USER_SERVICE_CONTROL_RIGHTS};;;{sid})")
        );
        // Must be idempotent on repeated calls.
        assert_eq!(
            append_user_service_control_ace_to_sddl(&updated, sid),
            updated
        );
    }

    #[test]
    fn inserts_before_sacl_section_when_present() {
        let base = "D:P(A;;CCLCSWRPWPDTLOCRRC;;;SY)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)";
        let sid = "S-1-5-21-1-2-3-1001";
        let updated = append_user_service_control_ace_to_sddl(base, sid);
        assert_eq!(
            updated,
            "D:P(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCLCRPWPDTLORC;;;S-1-5-21-1-2-3-1001)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)"
        );
    }

    #[test]
    fn ignores_malformed_or_empty_sid() {
        let base = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)";
        assert_eq!(append_user_service_control_ace_to_sddl(base, ""), base);
        assert_eq!(append_user_service_control_ace_to_sddl(base, "WD"), base);
        assert_eq!(
            append_user_service_control_ace_to_sddl(base, "S-1-5-21-1)(A;;GA;;;WD"),
            base
        );
    }
}
