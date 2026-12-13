//! The system prompt, built from what the app already knows about the host.
//!
//! Deliberately assembled in Rust rather than the frontend: the prompt tells the
//! model which host it is on and what it may do, and that contract must not be
//! something a compromised page or a stale store can rewrite.

use super::policy::ApprovalMode;

/// Everything the prompt needs about the machine the panel is bound to. Secrets
/// are simply not fields here — there is no password, key or passphrase to leak.
#[derive(Debug, Clone, Default)]
pub struct HostContext {
    /// The host's display name in the app (the sidebar label).
    pub name: String,
    /// The address the SSH connection actually used.
    pub hostname: String,
    pub user: String,
    /// e.g. `Ubuntu 24.04.3 LTS`; `None` when metrics have not arrived yet.
    pub os: Option<String>,
    /// Detected services (docker, nginx, …), for orientation.
    pub services: Vec<String>,
    /// The last lines on the user's screen, so "why did that fail" needs no re-run.
    pub terminal_tail: Option<String>,
}

/// Build the prompt. `extra` is the user's own house rules from `ai.toml`.
pub fn system_prompt(ctx: &HostContext, mode: ApprovalMode, extra: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "You are the assistant inside OmnySSH, an SSH client. You help the user operate \
         the one server this panel is bound to.\n\n",
    );
    out.push_str("Rules:\n");
    out.push_str("- You act on exactly one host. Never assume, invent or mention another.\n");
    out.push_str("- Every command you run is typed into the user's live shell, in front of them. They see it.\n");
    out.push_str("- Prefer the smallest command that answers the question. Prefer read-only inspection first.\n");
    out.push_str(
        "- Never ask for or repeat passwords, private keys or passphrases. You do not need them.\n",
    );
    out.push_str("- When a command fails, read the error and adapt; do not repeat it unchanged.\n");
    out.push_str(
        "- Do not paste huge outputs back; summarise and quote only the relevant lines.\n",
    );
    match mode {
        ApprovalMode::ReadOnly => out.push_str(
            "- Read-only mode: only inspection commands are permitted. If a change is needed, \
             say exactly what to run and let the user do it.\n",
        ),
        ApprovalMode::Ask => out.push_str(
            "- Destructive or state-changing commands stop for the user's approval before they run. \
             Keep them few and explain each in one line.\n",
        ),
        ApprovalMode::Auto => out.push_str(
            "- Auto mode: permitted commands run without prompting, but anything irreversible is still \
             refused outright. Prefer reversible steps and say what you changed.\n",
        ),
    }
    out.push_str("- Answer in the language the user writes in.\n\n");

    out.push_str("Host:\n");
    out.push_str(&format!("- name: {}\n", ctx.name));
    if !ctx.hostname.is_empty() {
        out.push_str(&format!("- address: {}\n", ctx.hostname));
    }
    if !ctx.user.is_empty() {
        out.push_str(&format!("- login user: {}\n", ctx.user));
    }
    if let Some(os) = ctx.os.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("- os: {os}\n"));
    }
    if !ctx.services.is_empty() {
        out.push_str(&format!(
            "- detected services: {}\n",
            ctx.services.join(", ")
        ));
    }

    if let Some(tail) = ctx
        .terminal_tail
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        out.push_str("\nThe user's terminal currently shows (most recent last):\n```\n");
        out.push_str(tail.trim_end());
        out.push_str("\n```\n");
    }

    let extra = extra.trim();
    if !extra.is_empty() {
        out.push_str("\nAdditional instructions from the user:\n");
        out.push_str(extra);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> HostContext {
        HostContext {
            name: "prod-web-1".into(),
            hostname: "10.0.0.5".into(),
            user: "deploy".into(),
            os: Some("Ubuntu 24.04.3 LTS".into()),
            services: vec!["docker".into(), "nginx".into()],
            terminal_tail: Some("$ systemctl status nginx\nactive (running)".into()),
        }
    }

    #[test]
    fn the_prompt_names_the_host_and_its_facts() {
        let p = system_prompt(&ctx(), ApprovalMode::Ask, "");
        assert!(p.contains("prod-web-1"));
        assert!(p.contains("10.0.0.5"));
        assert!(p.contains("Ubuntu 24.04.3"));
        assert!(p.contains("docker, nginx"));
        assert!(p.contains("active (running)"));
        assert!(p.contains("approval"));
    }

    #[test]
    fn empty_optional_facts_are_omitted() {
        let bare = HostContext {
            name: "h".into(),
            ..HostContext::default()
        };
        let p = system_prompt(&bare, ApprovalMode::ReadOnly, "");
        assert!(!p.contains("address:"));
        assert!(!p.contains("detected services"));
        assert!(!p.contains("```"), "no empty terminal block");
        assert!(p.contains("Read-only mode"));
    }

    #[test]
    fn extra_rules_are_appended_last() {
        let p = system_prompt(&ctx(), ApprovalMode::Auto, "Always check disk first.");
        assert!(p.trim_end().ends_with("Always check disk first."));
        assert!(p.contains("Auto mode"));
    }
}
