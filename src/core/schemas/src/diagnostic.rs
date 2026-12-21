//! Compiler diagnostics with file, line, and column positions

use core::fmt;
use serde::Serialize;

/// Diagnostic severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A single diagnostic record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub code: String,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(
            f,
            "{level}[{}]: {} ({}:{}:{})",
            self.code, self.message, self.file, self.line, self.column
        )
    }
}

/// Collects diagnostics and returns them in deterministic source order.
#[derive(Debug, Default)]
pub struct DiagnosticBag {
    items: Vec<Diagnostic>,
}

impl DiagnosticBag {
    /// Create an empty bag.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an error.
    pub fn error(
        &mut self,
        file: &str,
        line: u32,
        column: u32,
        code: &str,
        message: impl Into<String>,
    ) {
        self.items.push(Diagnostic {
            severity: Severity::Error,
            file: file.to_string(),
            line,
            column,
            code: code.to_string(),
            message: message.into(),
        });
    }

    /// Record a warning.
    pub fn warning(
        &mut self,
        file: &str,
        line: u32,
        column: u32,
        code: &str,
        message: impl Into<String>,
    ) {
        self.items.push(Diagnostic {
            severity: Severity::Warning,
            file: file.to_string(),
            line,
            column,
            code: code.to_string(),
            message: message.into(),
        });
    }

    /// Append diagnostics from another producer.
    pub fn extend(&mut self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        self.items.extend(diagnostics);
    }

    /// Whether any error has been recorded.
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|d| d.severity == Severity::Error)
    }

    /// Current diagnostics.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.items
    }

    /// Consume the bag and return diagnostics sorted by source position.
    pub fn into_sorted_vec(mut self) -> Vec<Diagnostic> {
        self.items.sort_by(|a, b| {
            (
                &a.file,
                a.line,
                a.column,
                &a.code,
                &a.message,
                format!("{:?}", a.severity),
            )
                .cmp(&(
                    &b.file,
                    b.line,
                    b.column,
                    &b.code,
                    &b.message,
                    format!("{:?}", b.severity),
                ))
        });
        self.items
    }
}
