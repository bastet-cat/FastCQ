use fastcq::{FastCq, FastCqConfig, IndexOptions, SqlDialect};
use std::{error::Error, fs, path::Path};

#[tokio::test]
async fn public_api_indexes_and_queries_supported_language_adapters() -> Result<(), Box<dyn Error>>
{
    let repository = tempfile::tempdir()?;
    let storage = tempfile::tempdir()?;
    let fixtures = [
        ("src/main.rs", "pub fn main() { let _value = 1; }\n"),
        ("src/main.go", "package fixture\nfunc Main() {}\n"),
        ("src/main.py", "def main():\n    return 1\n"),
        (
            "src/Main.java",
            "class Main { int value() { return 1; } }\n",
        ),
        ("src/Main.cs", "class Main { int Value() { return 1; } }\n"),
        (
            "src/main.c",
            "#define VALUE 1\nint main(void) { return VALUE; }\n",
        ),
        (
            "src/main.cpp",
            "#define VALUE 1\nint main() { return VALUE; }\n",
        ),
        ("src/main.ts", "export const value: number = 1;\n"),
        ("src/App.tsx", "const App = () => <main />;\n"),
        ("src/main.js", "export function main() { return 1; }\n"),
        ("src/App.jsx", "const App = () => <main />;\n"),
        ("src/postgres.sql", "SELECT 'value'::text;\n"),
    ];
    for (path, source) in fixtures {
        let full_path = repository.path().join(path);
        fs::create_dir_all(full_path.parent().expect("fixture has a parent"))?;
        fs::write(full_path, source)?;
    }

    let fastcq = FastCq::open(FastCqConfig::new(storage.path().join("all-languages.cqdb"))).await?;
    let indexed = fastcq
        .index_worktree_with_options(
            repository.path(),
            "fixture-revision",
            IndexOptions::default().with_sql_dialect(SqlDialect::PostgreSql),
        )
        .await?;
    assert_eq!(indexed.files_parsed, fixtures.len() as u64);
    for (path, source) in fixtures {
        let ast = fastcq
            .get_current_ast(Path::new(path), 16)
            .await?
            .unwrap_or_else(|| panic!("{path} AST was not queryable"));
        assert_eq!(ast.source_bytes, source.len() as u64, "{path}");
        assert!(ast.node_count > 0, "{path} has an empty AST");
        assert!(
            !ast.ast.node_type.is_empty(),
            "{path} has no root node type"
        );
    }

    let sqlite_repository = tempfile::tempdir()?;
    let sqlite_storage = tempfile::tempdir()?;
    fs::write(
        sqlite_repository.path().join("schema.sql"),
        "CREATE TABLE records (id INTEGER PRIMARY KEY AUTOINCREMENT);\n",
    )?;
    let sqlite = FastCq::open(FastCqConfig::new(sqlite_storage.path().join("sqlite.cqdb"))).await?;
    sqlite
        .index_worktree_with_options(
            sqlite_repository.path(),
            "sqlite-fixture-revision",
            IndexOptions::default().with_sql_dialect(SqlDialect::Sqlite),
        )
        .await?;
    let ast = sqlite
        .get_current_ast(Path::new("schema.sql"), 16)
        .await?
        .expect("SQLite SQL AST should be queryable");
    assert!(ast.node_count > 0);
    Ok(())
}
