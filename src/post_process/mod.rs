pub mod deterministic;

#[derive(Debug, Clone)]
pub struct ProcessContext<'a> {
    #[allow(dead_code)]
    pub language: &'a str,
}

/// Extensible post-processing boundary (deterministic rules in v1; future local LLM plugin ready).
pub trait TextPostProcessor: Send + Sync {
    fn process(&self, input: &str, ctx: &ProcessContext<'_>) -> String;
}
