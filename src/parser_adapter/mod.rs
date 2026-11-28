//! Tree-sitter adapters. This layer translates parser trees into domain values.
//! It does not persist data or resolve semantic symbols.

use crate::structural_domain::{
    IdentityPart, NormalizationProfile, StructuralFormat, StructuralNode,
};
use std::fmt;
use tree_sitter::{Language, Node, Parser};

pub const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TREE_DEPTH: usize = 512;
pub const MAX_NODE_COUNT: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageId {
    Rust,
    Go,
    Python,
    Java,
    CSharp,
    C,
    Cpp,
    Sql,
    SqlPostgres,
    SqlSqlite,
    TypeScript,
    Tsx,
    JavaScript,
    JavaScriptJsx,
}

impl LanguageId {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Python => "python",
            Self::Java => "java",
            Self::CSharp => "csharp",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Sql | Self::SqlPostgres | Self::SqlSqlite => "sql",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::JavaScriptJsx => "javascript-jsx",
        }
    }

    pub fn grammar_identity(self) -> &'static str {
        match self {
            Self::Rust => "tree-sitter-rust-0.24.2",
            Self::Go => "tree-sitter-go-0.23.4",
            Self::Python => "tree-sitter-python-0.25.0",
            Self::Java => "tree-sitter-java-0.23.5",
            Self::CSharp => "tree-sitter-c-sharp-0.24.0",
            Self::C => "tree-sitter-c-0.24.2",
            Self::Cpp => "tree-sitter-cpp-0.23.4",
            Self::Sql => "tree-sitter-sql-polyglot-0.1.1:base",
            Self::SqlPostgres => "tree-sitter-sql-polyglot-0.1.1:postgres",
            Self::SqlSqlite => "tree-sitter-sql-polyglot-0.1.1:sqlite",
            Self::TypeScript => "tree-sitter-typescript-0.23.2:typescript",
            Self::Tsx => "tree-sitter-typescript-0.23.2:tsx",
            Self::JavaScript => "tree-sitter-javascript-0.23.1",
            Self::JavaScriptJsx => "tree-sitter-javascript-0.23.1:jsx",
        }
    }

    fn tree_sitter_language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Sql => tree_sitter_sql_polyglot::LANGUAGE.into(),
            Self::SqlPostgres => tree_sitter_sql_polyglot::LANGUAGE_POSTGRES.into(),
            Self::SqlSqlite => tree_sitter_sql_polyglot::LANGUAGE_SQLITE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript | Self::JavaScriptJsx => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    /// Declares what this adapter can parse and what it does not interpret.
    pub fn coverage(self) -> CoverageDeclaration {
        let (grammar_scope, limitations) = match self {
            Self::Rust => (
                "Rust syntax",
                "No macro expansion, name resolution, or type checking.",
            ),
            Self::Go => (
                "Go syntax",
                "No build-tag evaluation, name resolution, or type checking.",
            ),
            Self::Python => (
                "Python syntax, including indentation-sensitive suites",
                "No import resolution, runtime semantics, or type checking.",
            ),
            Self::Java => (
                "Java syntax",
                "No preprocessing, name resolution, or type checking.",
            ),
            Self::CSharp => (
                "C# syntax",
                "No conditional compilation, name resolution, or type checking.",
            ),
            Self::C => (
                "C syntax with Tree-sitter preprocessor grammar nodes",
                "Macros are parsed syntactically; they are not expanded, and compiler flags/includes are not evaluated.",
            ),
            Self::Cpp => (
                "C++ syntax with Tree-sitter preprocessor grammar nodes",
                "Macros are parsed syntactically; they are not expanded, and compiler flags/includes are not evaluated.",
            ),
            Self::Sql => (
                "Base grammar bundled by tree-sitter-sql-polyglot",
                "This is a baseline SQL grammar, not a promise of complete vendor-dialect compatibility.",
            ),
            Self::SqlPostgres => (
                "PostgreSQL grammar bundled by tree-sitter-sql-polyglot",
                "Coverage is limited to the selected grammar version; server extensions and runtime semantics are not checked.",
            ),
            Self::SqlSqlite => (
                "SQLite grammar bundled by tree-sitter-sql-polyglot",
                "Coverage is limited to the selected grammar version; extensions and runtime semantics are not checked.",
            ),
            Self::TypeScript => (
                "TypeScript syntax using the TypeScript grammar (not TSX).",
                "No module resolution, type checking, tsconfig, or JSX transformation is performed.",
            ),
            Self::Tsx => (
                "TypeScript with JSX syntax using the TSX grammar.",
                "No module resolution, type checking, tsconfig, or JSX transformation is performed.",
            ),
            Self::JavaScript => (
                "JavaScript syntax using tree-sitter-javascript; the grammar also accepts JSX syntax.",
                "No module resolution, runtime semantics, or type checking is performed.",
            ),
            Self::JavaScriptJsx => (
                "JavaScript/JSX syntax using tree-sitter-javascript.",
                "No module resolution, runtime semantics, or type checking is performed.",
            ),
        };
        CoverageDeclaration {
            grammar_scope,
            limitations,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverageDeclaration {
    pub grammar_scope: &'static str,
    pub limitations: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseResult {
    pub root: StructuralNode,
    pub has_syntax_errors: bool,
    pub node_count: usize,
    pub format: StructuralFormat,
    lossless_source: Option<Vec<u8>>,
}

impl ParseResult {
    /// Returns the exact source bytes when parsed with the Lossless profile.
    pub fn reconstruct_source(&self) -> Option<&[u8]> {
        self.lossless_source.as_deref()
    }
}

pub struct TreeSitterAdapter {
    language: LanguageId,
    parser: Parser,
}

impl TreeSitterAdapter {
    pub fn new(language: LanguageId) -> Result<Self, ParseError> {
        let mut parser = Parser::new();
        parser
            .set_language(&language.tree_sitter_language())
            .map_err(|error| ParseError::Language(error.to_string()))?;
        Ok(Self { language, parser })
    }

    pub fn parse(
        &mut self,
        source: &[u8],
        profile: NormalizationProfile,
    ) -> Result<ParseResult, ParseError> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(ParseError::SourceTooLarge {
                actual: source.len(),
                maximum: MAX_SOURCE_BYTES,
            });
        }
        let tree = self
            .parser
            .parse(source, None)
            .ok_or(ParseError::Cancelled)?;
        let has_syntax_errors = tree.root_node().has_error();
        let mut count = 0usize;
        let root = normalize_node(
            tree.root_node(),
            source,
            profile_kind(&profile),
            0,
            None,
            &mut count,
        )?;
        let lossless_source =
            matches!(profile_kind(&profile), ProfileKind::Lossless).then(|| source.to_vec());
        let format = StructuralFormat::new(
            part("fastcq-ast-v1")?,
            part(self.language.name())?,
            part(self.language.grammar_identity())?,
            profile,
        );
        Ok(ParseResult {
            root,
            has_syntax_errors,
            node_count: count,
            format,
            lossless_source,
        })
    }
}

#[derive(Clone, Copy)]
enum ProfileKind {
    Structural,
    PreserveComments,
    Lossless,
}

fn profile_kind(profile: &NormalizationProfile) -> ProfileKind {
    match profile {
        NormalizationProfile::Structural => ProfileKind::Structural,
        NormalizationProfile::SemanticOriented | NormalizationProfile::Custom(_) => {
            ProfileKind::PreserveComments
        }
        NormalizationProfile::Lossless => ProfileKind::Lossless,
    }
}

fn normalize_node(
    node: Node<'_>,
    source: &[u8],
    profile: ProfileKind,
    depth: usize,
    field: Option<&str>,
    count: &mut usize,
) -> Result<StructuralNode, ParseError> {
    if depth > MAX_TREE_DEPTH {
        return Err(ParseError::TreeTooDeep {
            actual: depth,
            maximum: MAX_TREE_DEPTH,
        });
    }
    *count = count.checked_add(1).ok_or(ParseError::TooManyNodes)?;
    if *count > MAX_NODE_COUNT {
        return Err(ParseError::TooManyNodes);
    }

    let kind = node.kind();
    let is_comment = kind.contains("comment");
    let mut children = Vec::with_capacity(node.child_count());
    for index in 0..node.child_count() {
        let child = node.child(index).ok_or(ParseError::InvalidTree)?;
        if matches!(profile, ProfileKind::Structural) && child.kind().contains("comment") {
            continue;
        }
        let child_index = u32::try_from(index).map_err(|_| ParseError::InvalidTree)?;
        let child_field = node.field_name_for_child(child_index);
        children.push(normalize_node(
            child,
            source,
            profile,
            depth + 1,
            child_field,
            count,
        )?);
    }

    let value = match profile {
        ProfileKind::Lossless if depth == 0 => source.to_vec(),
        ProfileKind::Structural if is_comment => Vec::new(),
        _ if node.child_count() == 0 || is_comment => source
            .get(node.start_byte()..node.end_byte())
            .ok_or(ParseError::InvalidRange)?
            .to_vec(),
        _ => Vec::new(),
    };
    Ok(StructuralNode::new(
        part(kind)?,
        field.map(part).transpose()?,
        value,
        children,
    ))
}

fn part(value: &str) -> Result<IdentityPart, ParseError> {
    IdentityPart::new(value).map_err(|error| ParseError::Domain(error.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    SourceTooLarge { actual: usize, maximum: usize },
    TreeTooDeep { actual: usize, maximum: usize },
    TooManyNodes,
    InvalidRange,
    InvalidTree,
    Cancelled,
    Language(String),
    Domain(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceTooLarge { actual, maximum } => {
                write!(f, "source has {actual} bytes, maximum is {maximum}")
            }
            Self::TreeTooDeep { actual, maximum } => {
                write!(f, "syntax tree depth {actual} exceeds maximum {maximum}")
            }
            Self::TooManyNodes => f.write_str("syntax tree exceeds the node limit"),
            Self::InvalidRange => f.write_str("parser returned a source range outside the input"),
            Self::InvalidTree => f.write_str("parser returned an invalid child node"),
            Self::Cancelled => f.write_str("parsing was cancelled"),
            Self::Language(error) => write!(f, "cannot initialize grammar: {error}"),
            Self::Domain(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for ParseError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(language: LanguageId, source: &[u8], profile: NormalizationProfile) -> ParseResult {
        TreeSitterAdapter::new(language)
            .unwrap()
            .parse(source, profile)
            .unwrap()
    }

    #[test]
    fn rust_parse_is_deterministic_and_comments_do_not_change_structural_hash() {
        let left = parse(
            LanguageId::Rust,
            b"fn value() -> i32 { 7 }",
            NormalizationProfile::Structural,
        );
        let right = parse(
            LanguageId::Rust,
            b"// note\nfn value() -> i32 { 7 }",
            NormalizationProfile::Structural,
        );
        assert_eq!(
            left.root.structural_hash(&left.format),
            right.root.structural_hash(&right.format)
        );
        assert_eq!(left.format, right.format);
    }

    #[test]
    fn go_parse_includes_comments_in_semantic_profile() {
        let structural = parse(
            LanguageId::Go,
            b"package p\nfunc F() {}",
            NormalizationProfile::Structural,
        );
        let semantic = parse(
            LanguageId::Go,
            b"package p\n// docs\nfunc F() {}",
            NormalizationProfile::SemanticOriented,
        );
        assert_ne!(
            structural.root.structural_hash(&structural.format),
            semantic.root.structural_hash(&semantic.format)
        );
    }

    #[test]
    fn malformed_syntax_returns_a_deterministic_error_tree_marker() {
        let result = parse(
            LanguageId::Rust,
            b"fn broken( {",
            NormalizationProfile::Structural,
        );
        assert!(result.has_syntax_errors);
        assert!(result.node_count > 0);
        let repeated = parse(
            LanguageId::Rust,
            b"fn broken( {",
            NormalizationProfile::Structural,
        );
        assert!(repeated.has_syntax_errors);
        assert_eq!(
            result.root.structural_hash(&result.format),
            repeated.root.structural_hash(&repeated.format)
        );
    }

    #[test]
    fn go_malformed_syntax_is_reported_without_rejecting_partial_tree() {
        let result = parse(
            LanguageId::Go,
            b"package p\nfunc broken( {",
            NormalizationProfile::Structural,
        );
        assert!(result.has_syntax_errors);
        assert!(result.node_count > 0);
        let rust = parse(
            LanguageId::Rust,
            b"fn broken() {}",
            NormalizationProfile::Structural,
        );
        assert_ne!(result.format, rust.format);
    }

    #[test]
    fn python_indentation_sensitive_suites_parse_as_structure() {
        let indented = parse(
            LanguageId::Python,
            b"def value(flag):\n    if flag:\n        return 1\n    return 0\n",
            NormalizationProfile::Structural,
        );
        let flattened = parse(
            LanguageId::Python,
            b"def value(flag):\n    if flag:\n        return 1\n        return 0\n",
            NormalizationProfile::Structural,
        );
        assert!(!indented.has_syntax_errors);
        assert!(!flattened.has_syntax_errors);
        assert_ne!(
            indented.root.structural_hash(&indented.format),
            flattened.root.structural_hash(&flattened.format)
        );
        assert!(
            LanguageId::Python
                .coverage()
                .grammar_scope
                .contains("indentation-sensitive")
        );
    }

    #[test]
    fn java_and_csharp_source_parse_with_versioned_grammars() {
        let java = parse(
            LanguageId::Java,
            b"class Example { int value() { return 1; } }",
            NormalizationProfile::Structural,
        );
        let csharp = parse(
            LanguageId::CSharp,
            b"class Example { int Value() { return 1; } }",
            NormalizationProfile::Structural,
        );
        assert!(!java.has_syntax_errors);
        assert!(!csharp.has_syntax_errors);
        assert_ne!(java.format, csharp.format);
        assert!(java.format.grammar_identity().contains("0.23.5"));
        assert!(csharp.format.grammar_identity().contains("0.24.0"));
    }

    #[test]
    fn c_and_cpp_parse_preprocessor_directives_without_expanding_them() {
        let source = b"#define VALUE 7\n#if defined(ENABLED)\nint value() { return VALUE; }\n#else\nint value() { return 0; }\n#endif\n";
        let c = parse(LanguageId::C, source, NormalizationProfile::Structural);
        let cpp = parse(LanguageId::Cpp, source, NormalizationProfile::Structural);
        assert!(!c.has_syntax_errors);
        assert!(!cpp.has_syntax_errors);
        assert_ne!(c.format, cpp.format);
        assert!(
            LanguageId::C
                .coverage()
                .limitations
                .contains("not expanded")
        );
        assert!(
            LanguageId::Cpp
                .coverage()
                .limitations
                .contains("not expanded")
        );
    }

    #[test]
    fn sql_base_postgres_and_sqlite_grammars_are_explicitly_distinct() {
        let base = parse(
            LanguageId::Sql,
            b"SELECT id FROM records WHERE id = 1;",
            NormalizationProfile::Structural,
        );
        let postgres = parse(
            LanguageId::SqlPostgres,
            b"SELECT 'value'::text;",
            NormalizationProfile::Structural,
        );
        let sqlite = parse(
            LanguageId::SqlSqlite,
            b"CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT);",
            NormalizationProfile::Structural,
        );
        assert!(!base.has_syntax_errors);
        assert!(!postgres.has_syntax_errors);
        assert!(!sqlite.has_syntax_errors);
        assert!(postgres.format.grammar_identity().ends_with(":postgres"));
        assert!(sqlite.format.grammar_identity().ends_with(":sqlite"));
        assert_ne!(postgres.format, sqlite.format);
    }

    #[test]
    fn every_adapter_publishes_a_nonempty_coverage_declaration() {
        let languages = [
            LanguageId::Rust,
            LanguageId::Go,
            LanguageId::Python,
            LanguageId::Java,
            LanguageId::CSharp,
            LanguageId::C,
            LanguageId::Cpp,
            LanguageId::Sql,
            LanguageId::SqlPostgres,
            LanguageId::SqlSqlite,
            LanguageId::TypeScript,
            LanguageId::Tsx,
            LanguageId::JavaScript,
            LanguageId::JavaScriptJsx,
        ];
        for language in languages {
            let coverage = language.coverage();
            assert!(!coverage.grammar_scope.is_empty());
            assert!(!coverage.limitations.is_empty());
            assert!(!language.grammar_identity().is_empty());
        }
    }

    #[test]
    fn typescript_tsx_javascript_and_jsx_fixtures_are_deterministic() {
        let fixtures = [
            (
                LanguageId::TypeScript,
                b"export const count: number = 3;".as_slice(),
            ),
            (
                LanguageId::Tsx,
                b"const App = () => <main>Hi</main>;".as_slice(),
            ),
            (
                LanguageId::JavaScript,
                b"export function count() { return 3; }".as_slice(),
            ),
            (
                LanguageId::JavaScriptJsx,
                b"const App = () => <main>Hi</main>;".as_slice(),
            ),
        ];
        for (language, source) in fixtures {
            let first = parse(language, source, NormalizationProfile::Structural);
            let second = parse(language, source, NormalizationProfile::Structural);
            assert!(
                !first.has_syntax_errors,
                "{} fixture parsed with errors",
                language.name()
            );
            assert_eq!(first.format, second.format);
            assert_eq!(
                first.root.structural_hash(&first.format),
                second.root.structural_hash(&second.format)
            );
            assert!(first.format.grammar_identity().contains("0.23."));
        }
        assert_ne!(
            LanguageId::TypeScript.grammar_identity(),
            LanguageId::Tsx.grammar_identity()
        );
        assert_ne!(
            LanguageId::JavaScript.grammar_identity(),
            LanguageId::JavaScriptJsx.grammar_identity()
        );
    }

    #[test]
    fn lossless_profile_hash_tracks_source_formatting() {
        let compact = parse(
            LanguageId::Rust,
            b"fn value(){7}",
            NormalizationProfile::Lossless,
        );
        let formatted = parse(
            LanguageId::Rust,
            b"fn value() { 7 }\n",
            NormalizationProfile::Lossless,
        );
        assert_eq!(compact.reconstruct_source(), Some(&b"fn value(){7}"[..]));
        assert_eq!(
            formatted.reconstruct_source(),
            Some(&b"fn value() { 7 }\n"[..])
        );
        assert_ne!(
            compact.root.structural_hash(&compact.format),
            formatted.root.structural_hash(&formatted.format)
        );
        let structural = parse(
            LanguageId::Rust,
            b"fn value() { 7 }",
            NormalizationProfile::Structural,
        );
        assert_eq!(structural.reconstruct_source(), None);
    }

    #[test]
    fn source_size_is_bounded() {
        let mut adapter = TreeSitterAdapter::new(LanguageId::Rust).unwrap();
        let source = vec![b' '; MAX_SOURCE_BYTES + 1];
        assert!(matches!(
            adapter.parse(&source, NormalizationProfile::Structural),
            Err(ParseError::SourceTooLarge { .. })
        ));
    }
}
