use crate::model::{CheckResult, Outcome};

/// Alle resultater som pent formatert JSON, til stdout.
pub fn to_json(results: &[CheckResult]) -> serde_json::Result<String> {
    serde_json::to_string_pretty(results)
}

/// Kort oppsummering på én linje, til stderr.
pub fn summary(results: &[CheckResult]) -> String {
    let (mut healthy, mut degraded, mut unhealthy, mut unreachable) = (0, 0, 0, 0);
    for r in results {
        match r.outcome {
            Outcome::Healthy { .. } => healthy += 1,
            Outcome::Degraded { .. } => degraded += 1,
            Outcome::Unhealthy { .. } => unhealthy += 1,
            Outcome::Unreachable { .. } => unreachable += 1,
        }
    }
    format!(
        "{} checked: {healthy} healthy, {degraded} degraded, {unhealthy} unhealthy, {unreachable} unreachable",
        results.len()
    )
}

/// 0 hvis alt er oppe (`Degraded` regnes som oppe), 1 hvis minst ett mål feiler.
pub fn exit_code(results: &[CheckResult]) -> u8 {
    if results.iter().any(|r| r.outcome.is_failure()) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProbeError, Redirect};

    fn result(outcome: Outcome) -> CheckResult {
        CheckResult {
            url: "http://example.test".into(),
            outcome,
            latency_ms: 12,
            checked_at_unix_ms: 1_700_000_000_000,
            redirects: vec![],
        }
    }

    #[test]
    fn exit_code_is_zero_when_all_up() {
        let results = [
            result(Outcome::Healthy { code: 200 }),
            result(Outcome::Degraded { code: 200 }),
        ];
        assert_eq!(exit_code(&results), 0);
    }

    #[test]
    fn exit_code_is_one_when_any_target_fails() {
        let results = [
            result(Outcome::Healthy { code: 200 }),
            result(Outcome::Unhealthy { code: 503, expected: 200 }),
        ];
        assert_eq!(exit_code(&results), 1);

        let results = [result(Outcome::Unreachable { error: ProbeError::Timeout })];
        assert_eq!(exit_code(&results), 1);
    }

    #[test]
    fn exit_code_is_zero_for_empty_list() {
        assert_eq!(exit_code(&[]), 0);
    }

    #[test]
    fn summary_counts_each_outcome() {
        let results = [
            result(Outcome::Healthy { code: 200 }),
            result(Outcome::Healthy { code: 200 }),
            result(Outcome::Degraded { code: 200 }),
            result(Outcome::Unhealthy { code: 500, expected: 200 }),
            result(Outcome::Unreachable { error: ProbeError::Timeout }),
        ];
        assert_eq!(
            summary(&results),
            "5 checked: 2 healthy, 1 degraded, 1 unhealthy, 1 unreachable"
        );
    }

    #[test]
    fn json_contains_flattened_status_fields() {
        let json = to_json(&[result(Outcome::Unhealthy { code: 503, expected: 200 })]).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value[0]["url"], "http://example.test");
        assert_eq!(value[0]["status"], "unhealthy");
        assert_eq!(value[0]["code"], 503);
        assert_eq!(value[0]["expected"], 200);
        assert_eq!(value[0]["latency_ms"], 12);
    }

    #[test]
    fn json_describes_unreachable_error() {
        let json =
            to_json(&[result(Outcome::Unreachable { error: ProbeError::Timeout })]).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value[0]["status"], "unreachable");
        assert_eq!(value[0]["error"]["kind"], "timeout");
    }

    #[test]
    fn json_includes_redirect_chain_only_when_present() {
        let mut with = result(Outcome::Healthy { code: 200 });
        with.redirects = vec![Redirect {
            from: "http://a.test/".into(),
            code: 301,
            to: "https://a.test/".into(),
        }];
        let without = result(Outcome::Healthy { code: 200 });

        let json = to_json(&[with, without]).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value[0]["redirects"][0]["from"], "http://a.test/");
        assert_eq!(value[0]["redirects"][0]["code"], 301);
        assert_eq!(value[0]["redirects"][0]["to"], "https://a.test/");
        assert!(value[1].get("redirects").is_none());
    }
}
