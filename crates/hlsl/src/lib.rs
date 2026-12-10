// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded clean-room HLSL to Shader Model 5 DXBC compiler.
#![forbid(unsafe_code)]

pub mod ast;
pub mod codegen;
pub mod emit_dxbc;
pub mod parser;
pub mod preproc;
pub mod sema;

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Diagnostic {
    pub fn new(file: &str, line: usize, column: usize, message: impl Into<String>) -> Self {
        Self {
            file: file.to_owned(),
            line,
            column,
            message: message.into(),
        }
    }
    pub fn render(&self) -> String {
        format!(
            "{}:{}:{}: error: {}",
            self.file, self.line, self.column, self.message
        )
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileOutput {
    pub dxbc: Vec<u8>,
    pub preprocessed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Vertex5,
    Pixel5,
    Compute5,
}

impl Target {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "vs_5_0" => Some(Self::Vertex5),
            "ps_5_0" => Some(Self::Pixel5),
            "cs_5_0" => Some(Self::Compute5),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    UnsupportedTarget(String),
    Diagnostics(Vec<Diagnostic>),
}

impl CompileError {
    pub fn text(&self) -> String {
        match self {
            Self::UnsupportedTarget(target) => format!("unsupported HLSL target {target}"),
            Self::Diagnostics(diags) => diags
                .iter()
                .map(Diagnostic::render)
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

pub fn compile(
    source: &str,
    source_name: &str,
    entry: &str,
    target: Target,
    macros: &[(String, String)],
    resolver: &dyn preproc::IncludeResolver,
) -> Result<CompileOutput, CompileError> {
    let mut pp = preproc::Preprocessor::new(resolver);
    for (name, value) in macros {
        pp.define_object(name, value);
    }
    let preprocessed = pp
        .preprocess(source, source_name)
        .map_err(CompileError::Diagnostics)?;
    let module = parser::parse(&preprocessed, source_name).map_err(CompileError::Diagnostics)?;
    let program = sema::analyze(&module, entry, target).map_err(CompileError::Diagnostics)?;
    let dxbc = codegen::compile_program(&program).map_err(CompileError::Diagnostics)?;
    Ok(CompileOutput { dxbc, preprocessed })
}

pub fn preprocess_only(
    source: &str,
    source_name: &str,
    macros: &[(String, String)],
    resolver: &dyn preproc::IncludeResolver,
) -> Result<String, Vec<Diagnostic>> {
    let mut pp = preproc::Preprocessor::new(resolver);
    for (name, value) in macros {
        pp.define_object(name, value);
    }
    pp.preprocess(source, source_name)
}
