use crate::model::{Confidence, Evidence, Origin, PatternClass, Scope, Source};

/// Result of classification: confidence plus reason codes (§7.6). `None` → not a candidate.
pub type ClassifyOutcome = Option<(Confidence, Vec<String>)>;

fn pattern_reason(ev: &Evidence) -> Option<String> {
    match ev.pattern {
        PatternClass::Garbage => Some("pattern:garbage".to_string()),
        PatternClass::Cache => Some(format!("pattern:cache{}", detail_suffix(ev))),
        PatternClass::Build => Some(format!("pattern:build{}", detail_suffix(ev))),
        PatternClass::Dep => Some(format!("pattern:dep{}", detail_suffix(ev))),
        PatternClass::None => None,
    }
}

fn detail_suffix(ev: &Evidence) -> String {
    ev.pattern_detail.as_ref().map(|d| format!(":{}", d)).unwrap_or_default()
}

/// Rule 8 (§7.6): `obvious` is forbidden when the only source is mtime.
pub fn obvious_requires_non_mtime_source(sources: &[Source]) -> bool {
    sources.iter().any(|s| matches!(s, Source::Baseline | Source::Trace | Source::GitUntracked))
}

/// Apply §7.6 classification rules for a Session-origin candidate. Returns confidence and the
/// pattern/in-window/mentioned reason codes; base reasons (origin, scope) are added by callers.
pub fn classify_session(scope: Scope, ev: &Evidence) -> ClassifyOutcome {
    if ev.origin != Origin::Session {
        return None; // Tracked / Preexisting / Unknown handled before this call (§7.6 2–3).
    }

    let mut reasons = Vec::new();
    if let Some(r) = pattern_reason(ev) {
        reasons.push(r);
    }
    if ev.in_window {
        reasons.push("in-window".to_string());
    }
    if ev.trace_referenced {
        reasons.push("trace-reference".to_string());
    }
    if ev.baseline_created {
        reasons.push("baseline-created".to_string());
    }

    // Step 4a: build/dep/cache → review.
    if matches!(ev.pattern, PatternClass::Build | PatternClass::Dep | PatternClass::Cache) {
        return Some((Confidence::Review, reasons));
    }

    let confidence = match scope {
        Scope::Temp => {
            // Step 4c: temp — trace_referenced → obvious (unless mentioned in final);
            // otherwise baseline_created/in_window → review; nothing else qualifies.
            if ev.trace_referenced {
                if ev.mentioned_in_final {
                    Confidence::Review
                } else {
                    Confidence::Obvious
                }
            } else if ev.baseline_created || ev.in_window {
                Confidence::Review
            } else {
                return None;
            }
        }
        Scope::Project | Scope::Home => {
            // Step 4b: garbage without mention in the final answer → obvious, otherwise review.
            if ev.pattern == PatternClass::Garbage && !ev.mentioned_in_final {
                Confidence::Obvious
            } else {
                Confidence::Review
            }
        }
    };

    // Rule 8 guard: mtime-only evidence can never be obvious.
    let confidence = if confidence == Confidence::Obvious && !obvious_requires_non_mtime_source(&ev.sources) {
        reasons.push("mtime-only".to_string());
        Confidence::Review
    } else {
        confidence
    };

    Some((confidence, reasons))
}

/// Base reason codes derived from evidence sources (merged with classification reasons).
pub fn source_reasons(ev: &Evidence) -> Vec<String> {
    let mut v = Vec::new();
    for s in &ev.sources {
        match s {
            Source::Baseline => v.push("baseline-created".to_string()),
            Source::Trace => v.push("trace-write".to_string()),
            Source::GitUntracked => v.push("git-untracked".to_string()),
            Source::Mtime => v.push("mtime-in-window".to_string()),
            Source::CommandRef => v.push("command-ref".to_string()),
        }
    }
    if ev.mentioned_in_final {
        v.push("mentioned-in-final".to_string());
    }
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Table-driven tests: evidence → confidence (§14.1).
    #[test]
    fn classification_table() {
        // (scope, origin, sources, pattern, trace_ref, mentioned, in_window, expected)
        type Case<'a> = (Scope, Origin, Vec<Source>, PatternClass, bool, bool, bool, Option<&'a str>);
        let cases: &[Case] = &[
            // project garbage + session + baseline → obvious
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Baseline],
                PatternClass::Garbage,
                false,
                false,
                true,
                Some("obvious"),
            ),
            // project garbage but mentioned in final → review
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Trace],
                PatternClass::Garbage,
                true,
                true,
                true,
                Some("review"),
            ),
            // project non-garbage session file → review
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Trace],
                PatternClass::None,
                true,
                false,
                true,
                Some("review"),
            ),
            // build pattern → review even when obvious-looking
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Baseline],
                PatternClass::Build,
                true,
                false,
                true,
                Some("review"),
            ),
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Baseline],
                PatternClass::Dep,
                false,
                false,
                true,
                Some("review"),
            ),
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Baseline],
                PatternClass::Cache,
                false,
                false,
                true,
                Some("review"),
            ),
            // tracked/preexisting/unknown → not candidates
            (
                Scope::Project,
                Origin::Tracked,
                vec![Source::GitUntracked],
                PatternClass::Garbage,
                false,
                false,
                true,
                None,
            ),
            (Scope::Project, Origin::Preexisting, vec![Source::Mtime], PatternClass::None, false, false, true, None),
            (Scope::Project, Origin::Unknown, vec![], PatternClass::None, false, false, false, None),
            // temp: trace referenced → obvious; mentioned in final downgrades to review
            (Scope::Temp, Origin::Session, vec![Source::Trace], PatternClass::None, true, false, true, Some("obvious")),
            (Scope::Temp, Origin::Session, vec![Source::Trace], PatternClass::None, true, true, true, Some("review")),
            // temp: in-window only → review (other programs write to temp too)
            (Scope::Temp, Origin::Session, vec![Source::Mtime], PatternClass::None, false, false, true, Some("review")),
            // temp: nothing → not a candidate
            (Scope::Temp, Origin::Session, vec![], PatternClass::None, false, false, false, None),
            // rule 8: mtime-only can never be obvious even for garbage in project scope
            (
                Scope::Project,
                Origin::Session,
                vec![Source::Mtime],
                PatternClass::Garbage,
                false,
                false,
                true,
                Some("review"),
            ),
        ];

        for (scope, origin, sources, pattern, trace_ref, mentioned, in_window, expected) in cases {
            let e = Evidence {
                origin: *origin,
                sources: sources.clone(),
                trace_referenced: *trace_ref,
                mentioned_in_final: *mentioned,
                pattern: *pattern,
                pattern_detail: None,
                in_window: *in_window,
                baseline_created: matches!(expected, Some("obvious"))
                    && scope == &Scope::Project
                    && sources.contains(&Source::Baseline),
            };
            let got = classify_session(*scope, &e).map(|(c, _)| match c {
                Confidence::Obvious => "obvious",
                Confidence::Review => "review",
            });
            assert_eq!(got, *expected, "case: {:?} {:?}", scope, e);
        }
    }

    #[test]
    fn source_reasons_codes() {
        let e = Evidence {
            origin: Origin::Session,
            sources: vec![Source::Trace],
            trace_referenced: true,
            mentioned_in_final: false,
            pattern: PatternClass::None,
            pattern_detail: None,
            in_window: true,
            baseline_created: false,
        };
        assert!(source_reasons(&e).contains(&"trace-write".to_string()));
    }
}
