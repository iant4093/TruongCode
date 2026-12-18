//! Additional deny checks on literal shell statements. This is not a shell
//! interpreter: no substitution runs and no part can authorize a request.
//! Full-target glob matching and approval remain in the parent engine.

use super::{
    escape_glob_literal, normalize_target, CompiledRule, PermissionAction, PermissionEffect,
    PermissionScope,
};

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Engine,
    Agent,
}

fn specific_deny(rule: &CompiledRule) -> bool {
    rule.rule.action == PermissionAction::Shell
        && rule.rule.effect == PermissionEffect::Deny
        && !matches!(rule.rule.pattern.as_str(), "*" | "**")
}

/// Respect declared precedence on each statement. In the base engine global
/// denies are absolute. An agent's specificity-ordered rules use last match.
/// A fallback deny applies to the whole request, never to a fragment in
/// isolation (e.g. a trusted agent with a more specific allow).
fn matching_rule<'a>(
    rules: &'a [CompiledRule],
    policy: Policy,
    target: &str,
) -> Option<&'a CompiledRule> {
    let mut selected = None;
    for rule in rules {
        if rule.rule.action != PermissionAction::Shell || !rule.matcher.is_match(target) {
            continue;
        }
        selected = Some(rule);
        if specific_deny(rule)
            && matches!(policy, Policy::Engine)
            && rule.rule.scope == PermissionScope::Global
        {
            break;
        }
    }
    selected
}

pub(super) fn component_denied(rules: &[CompiledRule], policy: Policy, target: &str) -> bool {
    if !rules.iter().any(specific_deny) {
        return false;
    }

    let check = |part: &str| {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return false;
        }
        let normalized = normalize_target(trimmed);
        if let Some(rule) = matching_rule(rules, policy, &normalized) {
            if specific_deny(rule) {
                return trimmed != target;
            }
            // A literal exception for this exact spelling takes precedence
            // over a broader rule on a dequoted approximation. The scanner
            // still checks any other statements and nested substitutions.
            if rule.rule.pattern == normalized
                || rule.rule.pattern == escape_glob_literal(&normalized)
            {
                return false;
            }
        }
        // Also recognize quoted command names and ordinary shell whitespace.
        // This is checked after splitting so quoted argument contents never
        // become a second statement.
        let unquoted = normalized.replace(['\'', '"'], "");
        let plain = unquoted.split_whitespace().collect::<Vec<_>>().join(" ");
        if plain != normalized && matching_rule(rules, policy, &plain).is_some_and(specific_deny) {
            return true;
        }
        // A command can follow a control word or a simple variable assignment
        // in the same statement. Avoid treating arbitrary argument words as
        // separate commands.
        let mut command = plain.as_str();
        while let Some((word, rest)) = command.split_once(' ') {
            let assignment = word.split_once('=').is_some_and(|(name, _)| {
                name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            });
            if assignment
                || matches!(
                    word,
                    "{" | "!" | "if" | "then" | "else" | "elif" | "while" | "until" | "do"
                )
            {
                command = rest;
            } else {
                break;
            }
        }
        command != plain && matching_rule(rules, policy, command).is_some_and(specific_deny)
    };

    // The tool appends its approved directory on a separate line. An exact
    // deny must still apply to the command alone, including multiline commands.
    if let Some((command, directory)) = target.rsplit_once("\n[workdir: ") {
        if directory.ends_with(']') && check(command) {
            return true;
        }
    }

    scan(target, false, check)
        // cmd.exe treats single quotes as ordinary characters. On Windows
        // check its list operators as well as the PowerShell spelling.
        || (cfg!(windows) && target.contains('\'') && target.contains(['&', '|']) && scan(target, true, check))
}

#[derive(Default)]
struct Frame {
    start: usize,
    quote: Option<char>,
    close: Option<char>,
    redirect_seen: bool,
}

/// Scan unquoted list/pipeline operators and nested command substitutions.
/// Keep the outer spelling as a candidate as well, e.g. `tool $(arg)`.
fn scan(target: &str, cmd: bool, check: impl Fn(&str) -> bool) -> bool {
    let mut frame = Frame::default();
    let mut outer = Vec::new();
    let mut escaped = false;
    let mut dollar = false;
    for (index, ch) in target.char_indices() {
        let after_dollar = std::mem::replace(&mut dollar, false);
        if std::mem::take(&mut escaped) {
            continue;
        }
        if frame.quote == Some('\'') {
            if ch == '\'' {
                frame.quote = None;
            }
            continue;
        }
        if ch == '\\' && !cfg!(windows) {
            escaped = true;
            continue;
        }
        if frame.quote == Some(ch) {
            frame.quote = None;
            continue;
        }
        if frame.quote.is_none() && (ch == '"' || (ch == '\'' && !cmd)) {
            frame.quote = Some(ch);
            continue;
        }
        if frame.quote.is_none() && frame.close == Some(ch) {
            if check(&target[frame.start..index]) {
                return true;
            }
            frame = outer.pop().unwrap_or_default();
            continue;
        }
        if ch == '`' || (ch == '(' && (frame.quote.is_none() || after_dollar)) {
            // Bound the number of overlapping slices matched against policy.
            // Excessive nesting is indeterminate and must not bypass a deny.
            if outer.len() >= 32 {
                return true;
            }
            outer.push(frame);
            frame = Frame {
                start: index + 1,
                close: Some(if ch == '`' { '`' } else { ')' }),
                ..Frame::default()
            };
        } else if frame.quote.is_none() && matches!(ch, ';' | '&' | '|' | '\n' | '\r') {
            if check(&target[frame.start..index]) {
                return true;
            }
            frame.start = index + 1;
            frame.redirect_seen = false;
        } else if frame.quote.is_none() && !frame.redirect_seen && matches!(ch, '<' | '>') {
            // Check the command before a redirect. The destination itself
            // is a filename, not another command.
            if check(&target[frame.start..index]) {
                return true;
            }
            frame.redirect_seen = true;
        }
        dollar = ch == '$';
    }
    check(&target[frame.start..])
}
