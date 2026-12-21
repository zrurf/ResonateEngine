//! Console command registration, flags, and line execution

use std::collections::BTreeMap;
use std::fmt;
use std::ops::BitOr;
use std::sync::Arc;

use thiserror::Error;

use crate::cvar::is_qualified_name;

/// Flags controlling command availability in release builds and tooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConsoleCommandFlags(u8);

impl ConsoleCommandFlags {
    pub const NONE: Self = Self(0);
    pub const DEVELOPMENT_ONLY: Self = Self(1 << 0);
    pub const CHEAT: Self = Self(1 << 1);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn hidden_in_release(self) -> bool {
        self.contains(Self::DEVELOPMENT_ONLY) || self.contains(Self::CHEAT)
    }
}

impl BitOr for ConsoleCommandFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

type ConsoleHandler = Arc<dyn Fn(&[String]) -> Result<String, String> + Send + Sync>;

/// Registered console command implementation.
pub struct ConsoleCommand {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub flags: ConsoleCommandFlags,
    handler: ConsoleHandler,
}

impl Clone for ConsoleCommand {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            description: self.description.clone(),
            usage: self.usage.clone(),
            flags: self.flags,
            handler: self.handler.clone(),
        }
    }
}

impl fmt::Debug for ConsoleCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleCommand")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("usage", &self.usage)
            .field("flags", &self.flags)
            .finish_non_exhaustive()
    }
}

impl ConsoleCommand {
    pub fn new<F>(name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(&[String]) -> Result<String, String> + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            description: String::new(),
            usage: String::new(),
            flags: ConsoleCommandFlags::NONE,
            handler: Arc::new(handler),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn with_usage(mut self, usage: impl Into<String>) -> Self {
        self.usage = usage.into();
        self
    }

    pub fn with_flags(mut self, flags: ConsoleCommandFlags) -> Self {
        self.flags = flags;
        self
    }

    pub fn info(&self) -> ConsoleCommandInfo {
        ConsoleCommandInfo {
            name: self.name.clone(),
            description: self.description.clone(),
            usage: self.usage.clone(),
            flags: self.flags,
        }
    }

    pub fn execute(&self, args: &[String]) -> Result<String, ConsoleError> {
        (self.handler)(args).map_err(|message| ConsoleError::CommandFailed {
            name: self.name.clone(),
            message,
        })
    }
}

/// Metadata for a registered console command without its handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleCommandInfo {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub flags: ConsoleCommandFlags,
}

/// Errors from console command registration or execution.
#[derive(Debug, Error)]
pub enum ConsoleError {
    #[error("console command registry is frozen")]
    Frozen,
    #[error("invalid console command name '{0}': expected '<namespace>.<name>'")]
    InvalidName(String),
    #[error("console command '{0}' is already registered")]
    DuplicateCommand(String),
    #[error("unknown console command '{0}'")]
    UnknownCommand(String),
    #[error("console command '{name}' failed: {message}")]
    CommandFailed { name: String, message: String },
    #[error("invalid console command line: {0}")]
    InvalidLine(String),
}

impl ConsoleError {
    fn invalid_line(message: impl Into<String>) -> Self {
        Self::InvalidLine(message.into())
    }
}

/// Registry of console commands; registration freezes after initialization.
#[derive(Clone, Default)]
pub struct ConsoleRegistry {
    commands: BTreeMap<String, ConsoleCommand>,
    frozen: bool,
}

impl fmt::Debug for ConsoleRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleRegistry")
            .field("commands", &self.commands.keys().collect::<Vec<_>>())
            .field("frozen", &self.frozen)
            .finish()
    }
}

impl ConsoleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, command: ConsoleCommand) -> Result<(), ConsoleError> {
        if self.frozen {
            return Err(ConsoleError::Frozen);
        }
        if !is_qualified_name(&command.name) {
            return Err(ConsoleError::InvalidName(command.name));
        }
        if self.commands.contains_key(&command.name) {
            return Err(ConsoleError::DuplicateCommand(command.name));
        }
        let name = command.name.clone();
        self.commands.insert(name, command);
        Ok(())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.commands.contains_key(name)
    }

    pub fn command(&self, name: &str) -> Option<&ConsoleCommand> {
        self.commands.get(name)
    }

    pub fn names(&self) -> Vec<String> {
        self.commands.keys().cloned().collect()
    }

    pub fn infos(&self) -> Vec<ConsoleCommandInfo> {
        self.commands.values().map(ConsoleCommand::info).collect()
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn execute(&self, name: &str, args: &[String]) -> Result<String, ConsoleError> {
        let command = self
            .commands
            .get(name)
            .ok_or_else(|| ConsoleError::UnknownCommand(name.to_string()))?;
        command.execute(args)
    }

    /// Parse a line into a command name and arguments, honoring single/double quotes.
    pub fn execute_line(&self, line: &str) -> Result<String, ConsoleError> {
        let tokens = parse_line(line)?;
        let (name, args) = tokens
            .split_first()
            .ok_or_else(|| ConsoleError::invalid_line("empty command"))?;
        self.execute(name, args)
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    pub(crate) fn snapshot(&self) -> Self {
        self.clone()
    }

    pub(crate) fn restore(&mut self, snapshot: Self) {
        *self = snapshot;
    }
}

fn parse_line(line: &str) -> Result<Vec<String>, ConsoleError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut token_started = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            token_started = true;
            escaped = false;
            continue;
        }
        match quote {
            Some(active) => {
                if ch == '\\' {
                    escaped = true;
                } else if ch == active {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\\' => {
                    escaped = true;
                    token_started = true;
                }
                '"' | '\'' => {
                    quote = Some(ch);
                    token_started = true;
                }
                ch if ch.is_whitespace() => {
                    if token_started {
                        tokens.push(std::mem::take(&mut current));
                        token_started = false;
                    }
                }
                other => {
                    current.push(other);
                    token_started = true;
                }
            },
        }
    }

    if quote.is_some() {
        return Err(ConsoleError::invalid_line("unterminated quote"));
    }
    if escaped {
        return Err(ConsoleError::invalid_line("trailing escape"));
    }
    if token_started {
        tokens.push(current);
    }
    Ok(tokens)
}
