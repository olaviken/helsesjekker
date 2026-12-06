#[derive(Debug, Clone)]
pub struct Check {
    pub url: String,
    pub expected_status: u16,
}

#[derive(Debug)]
pub struct CheckResult {
    pub url: String,
    pub outcome: Outcome,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Healthy,
    UnexpectedStatus(u16),
    Failed(String),
}

