//! The `jlens` command-line interface.
//!
//! Exit codes: `0` success, `1` the expression has errors (syntax or evaluation), `2` usage or
//! I/O problems (unreadable files, invalid JSON input).

mod errors;
mod eval;
mod files;
mod functions;
mod output;
mod reads;
mod report;
mod schema;
mod test;

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use jlens_core::{Diagnostic, Severity};
use jlens_lsp::{config, file};
use jlens_schema::{JsonType, LanguageService};
use serde_json::Value;

// Evaluation allocates for most of its work. The default allocators of musl (the Linux release
// binaries) and Windows make it up to 11 and 2 times slower; see the performance chapter.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Evaluate, check and explain JSONata expressions.
#[derive(Parser)]
#[command(
    name = "jlens",
    version,
    about,
    after_help = "Run `jlens <command> --help` for the options of each command."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Evaluate an expression against JSON input (a document, or one per line with --ndjson).
    Eval(eval::EvalArgs),
    /// Check an expression for syntax errors, annotation problems and unknown fields.
    Check(CheckArgs),
    /// Print the fields an expression reads of its input and bindings, as JSON.
    Reads(reads::ReadsArgs),
    /// Run files of test cases: inputs, bindings and the expected result or error code.
    Test(test::TestArgs),
    /// List the built-in functions, or describe one.
    Functions(functions::FunctionsArgs),
    /// List the error and warning codes, or describe one.
    Errors(errors::ErrorsArgs),
    /// Infer schemas from sample documents and query the language service.
    #[command(subcommand)]
    Schema(schema::SchemaCommand),
    /// Print the tokens or syntax tree of an expression (for debugging expressions and jlens).
    Ast(AstArgs),
    /// Run the language server (LSP) over standard input and output, for editors. It is
    /// configured by the `jlens.json` of each workspace folder.
    Lsp(LspArgs),
}

/// The options of `jlens lsp`.
#[derive(Args)]
struct LspArgs {
    /// Read schemas only from files inside the workspace folder whose configuration names them,
    /// for a workspace the editor does not trust.
    #[arg(long)]
    untrusted: bool,
}

/// Where the expression comes from.
#[derive(Args)]
pub struct ExprSource {
    /// The JSONata expression (omit when using --file).
    #[arg(required_unless_present = "file")]
    expr: Option<String>,
    /// Read the expression from a file.
    #[arg(short, long, conflicts_with = "expr")]
    file: Option<PathBuf>,
}

impl ExprSource {
    /// The expression text and a name for messages (`<expr>` or the file path). An argument may
    /// be what a shell read from a file, with the file's byte order mark.
    pub fn read(&self) -> Result<(String, String)> {
        match (&self.expr, &self.file) {
            (Some(expr), _) => Ok((file::without_mark(expr.clone()), "<expr>".to_owned())),
            (None, Some(file)) => Ok((files::read(file)?, file.display().to_string())),
            (None, None) => unreachable!("clap requires an expression or --file"),
        }
    }
}

#[derive(Args)]
struct CheckArgs {
    /// The JSONata expression (omit when using --file).
    #[arg(required_unless_present = "files")]
    expr: Option<String>,
    /// Read expressions from files: several, or glob patterns such as `rules/*.jsonata`.
    #[arg(short, long = "file", value_name = "FILE", num_args = 1.., conflicts_with = "expr")]
    files: Vec<String>,
    /// Print the diagnostics of all expressions as one compact JSON array.
    #[arg(long)]
    json: bool,
    /// Fail with exit code 1 on warnings too.
    #[arg(long)]
    deny_warnings: bool,
    /// Also report fields that this schema (JSON Schema, e.g. from `jlens schema infer`) lacks.
    /// It replaces the schema that the configuration gives a file.
    #[arg(long, value_name = "FILE")]
    schema: Option<PathBuf>,
    /// The configuration that gives files a schema, variables and host functions, as for the
    /// language server [default: the `jlens.json` of the current directory, if there is one].
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Give the expression of the argument the configuration of this file, as if it were its
    /// contents. The file need not exist.
    #[arg(long, value_name = "FILE", conflicts_with = "files")]
    path: Option<PathBuf>,
    #[command(flatten)]
    expect: Expect,
}

/// What the expressions are expected to give, and where they run, beyond the configuration.
#[derive(Args)]
pub struct Expect {
    /// The JSON types the result is expected to have (`boolean`, or `number,string`): a result
    /// that never, or not always, has one is warned about. It replaces the configuration's
    /// `resultType`.
    #[arg(long, value_name = "TYPES", value_delimiter = ',', value_parser = json_type)]
    result_type: Vec<JsonType>,
    /// Check each expression as the body of the steps of this path (`items[]`), with an item as
    /// its context. It replaces the configuration's `contextPath`.
    #[arg(long, value_name = "PATH", value_parser = context_path)]
    context_path: Option<String>,
    /// The name of `--result-type` in 0.34, refused with the new one.
    #[arg(long = "result", hide = true, value_name = "TYPES", value_parser = now_result_type)]
    old_result: Option<String>,
    /// The name of `--context-path` in 0.34, refused with the new one.
    #[arg(long = "context", hide = true, value_name = "PATH", value_parser = now_context_path)]
    old_context: Option<String>,
}

fn now_result_type(_: &str) -> Result<String, String> {
    Err("this flag is now --result-type".to_owned())
}

fn now_context_path(_: &str) -> Result<String, String> {
    Err("this flag is now --context-path".to_owned())
}

impl Expect {
    /// `service`, with these expectations declared.
    pub fn apply(&self, mut service: LanguageService) -> LanguageService {
        if !self.result_type.is_empty() {
            service = service.with_result_type(self.result_type.iter().copied());
        }
        if let Some(path) = &self.context_path {
            service = service.with_context_path(path);
        }
        service
    }
}

/// Reads a context path, which must be written as a path.
fn context_path(path: &str) -> Result<String, String> {
    LanguageService::check_context_path(path).map(|()| path.to_owned())
}

/// Reads a JSON type's name, as JSON Schema writes it.
fn json_type(name: &str) -> Result<JsonType, String> {
    serde_json::from_value(Value::String(name.to_owned())).map_err(|_| {
        "expected one of null, boolean, integer, number, string, array, object".to_owned()
    })
}

#[derive(Args)]
struct AstArgs {
    #[command(flatten)]
    source: ExprSource,
    /// Print the token stream instead of the tree.
    #[arg(long, conflicts_with_all = ["raw", "recover"])]
    tokens: bool,
    /// Print the raw parse tree, before post-processing.
    #[arg(long)]
    raw: bool,
    /// Keep going after syntax errors and print the partial tree.
    #[arg(long)]
    recover: bool,
}

/// Stack size of the thread doing the work. The main thread's stack is small on some platforms
/// (1 MiB on Windows), and walking a deeply nested syntax tree (to print it, for example) is
/// recursive.
const STACK_SIZE: usize = 64 * 1024 * 1024;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let worker = std::thread::Builder::new()
        .stack_size(STACK_SIZE)
        .spawn(move || run(cli))
        .expect("spawning the worker thread");
    let result = worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    match result {
        Ok(code) => code,
        Err(err) if output::is_broken_pipe(&err) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Eval(args) => eval::run(args),
        Command::Check(args) => check(args),
        Command::Reads(args) => reads::run(args),
        Command::Test(args) => test::run(args),
        Command::Functions(args) => functions::run(args),
        Command::Errors(args) => errors::run(args),
        Command::Schema(cmd) => schema::run(cmd),
        Command::Ast(args) => ast(args),
        Command::Lsp(args) => {
            let trust = match args.untrusted {
                true => config::Trust::Untrusted,
                false => config::Trust::Trusted,
            };
            match jlens_lsp::run_stdio_with(trust) {
                // The protocol's exit code for an `exit` before `shutdown`.
                Err(e) if e.is::<jlens_lsp::ExitBeforeShutdown>() => return Ok(ExitCode::from(1)),
                result => result.map_err(|e| anyhow::anyhow!("language server: {e}"))?,
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Reads and parses a JSON file.
pub fn read_json(path: &Path) -> Result<Value> {
    parse_json(&files::read(path)?).with_context(|| format!("parsing {}", path.display()))
}

/// Parses JSON text into a `Value` or a case file as `serde_json` does, numbers kept exact, but
/// with arrays and objects nested up to jlens's limit, 1,000 levels, as `Document::parse` reads
/// them, rather than `serde_json`'s 128 (0.36 #23). Text nested deeper fails with
/// `Document::parse`'s error, found by a loop, before `serde_json`'s recursion could exhaust the
/// stack.
pub fn parse_json<T: serde::de::DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    if nests_deeper(text, 1_000)
        && let Err(e) = jlens_core::Document::parse(text)
    {
        return Err(e);
    }
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let value = serde::Deserialize::deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

/// Whether arrays and objects nest more than `limit` levels deep somewhere in JSON text.
fn nests_deeper(text: &str, limit: usize) -> bool {
    let (mut depth, mut string, mut escaped) = (0usize, false, false);
    for b in text.bytes() {
        if string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Prints a value as pretty JSON on stdout.
pub fn print_json(value: &impl serde::Serialize) -> Result<()> {
    output::line(&serde_json::to_string_pretty(value)?)
}

/// The entries of the configuration `config`, or of the `jlens.json` of `cwd`, if there is one.
fn entries(config: Option<&PathBuf>, cwd: &Path) -> Result<Vec<config::Entry>> {
    match config {
        Some(path) => {
            let root = absolute(cwd, path);
            let root = root.parent().unwrap_or(cwd);
            // As `jlens.json` is read: a regular file of a bounded size (0.39 #50).
            config::load_file(path, root).map_err(anyhow::Error::msg)
        }
        None => config::load(cwd).map_err(anyhow::Error::msg),
    }
}

/// The language service of one expression, as `check` makes it: of the schema in `schema`, with
/// the variables and host functions that the configuration declares for `file`, whose schema it
/// takes when `schema` is none.
pub fn service_for(
    file: Option<&Path>,
    schema: Option<&PathBuf>,
    config: Option<&PathBuf>,
) -> Result<LanguageService> {
    let schema = schema.map(|path| schema::load(path)).transpose()?;
    let cwd = std::env::current_dir().context("reading the current directory")?;
    let entries = entries(config, &cwd)?;
    let entry = file
        .and_then(|file| config::find(&entries, &absolute(&cwd, file)))
        .map(|(_, entry)| entry);
    let made = match (entry, schema) {
        (Some(entry), Some(schema)) => entry.declare(LanguageService::new(Some(schema))),
        (Some(entry), None) => entry.service(),
        (None, schema) => return Ok(LanguageService::new(schema)),
    };
    if !made.problems.is_empty() {
        let name = config.map_or(Path::new(config::FILE_NAME), PathBuf::as_path);
        anyhow::bail!("{}: {}", name.display(), made.problems.join("; "));
    }
    schema::warn(&made.notes);
    Ok(made.service)
}

fn check(args: CheckArgs) -> Result<ExitCode> {
    // Read every expression first, so that an unreadable file prints nothing on stdout. The marks
    // stay in the texts: they are warned about.
    let sources = match &args.expr {
        Some(expr) => vec![(expr.clone(), None)],
        None => files::expand(&args.files)?
            .into_iter()
            .map(|file| Ok((files::read_marked(&file)?, Some(file))))
            .collect::<Result<Vec<_>>>()?,
    };
    let schema = args.schema.as_deref().map(schema::load).transpose()?;
    let schema = schema.map(Arc::new);
    let cwd = std::env::current_dir().context("reading the current directory")?;
    let entries = entries(args.config.as_ref(), &cwd)?;
    // The entry of each file (none for an inline expression), and one service per entry.
    let finder = config::Finder::new(&entries);
    let keys: Vec<Option<usize>> = sources
        .iter()
        .map(|(_, file)| {
            let path = absolute(&cwd, file.as_deref().or(args.path.as_deref())?);
            finder.find(&path)
        })
        .collect();
    let mut schemas = config::Schemas::new(config::Trust::Trusted);
    let mut services: HashMap<Option<usize>, LanguageService> = HashMap::new();
    for &key in &keys {
        if services.contains_key(&key) {
            continue;
        }
        let service = LanguageService::new(None);
        let service = match &schema {
            Some(schema) => service.with_schema(schema.clone()),
            None => service,
        };
        let made = match key {
            Some(i) if schema.is_some() => schemas.declare(&entries[i], service),
            Some(i) => schemas.service(&entries[i]),
            None => {
                services.insert(key, args.expect.apply(service));
                continue;
            }
        };
        if !made.problems.is_empty() {
            let name = args
                .config
                .as_deref()
                .unwrap_or(Path::new(config::FILE_NAME));
            anyhow::bail!("{}: {}", name.display(), made.problems.join("; "));
        }
        schema::warn(&made.notes);
        services.insert(key, args.expect.apply(made.service));
    }
    let (mut errors, mut warnings) = (0, 0);
    let mut json = Vec::new();
    for ((source, file), key) in sources.iter().zip(&keys) {
        let file = file.as_ref().map(|f| f.display().to_string());
        let diagnostics = services[key].diagnostics(source);
        let file_errors = diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let file_warnings = diagnostics.len() - file_errors;
        errors += file_errors;
        warnings += file_warnings;
        let name = file.as_deref().unwrap_or("<expr>");
        let lines = report::Lines::of(source);
        if args.json {
            for diagnostic in &diagnostics {
                json.push(diagnostic_json(&lines, file.as_deref(), diagnostic)?);
            }
            continue;
        }
        for diagnostic in &diagnostics {
            eprint!("{}", lines.render(name, diagnostic));
        }
        let name = report::plain(name);
        if diagnostics.is_empty() {
            eprintln!("{name}: ok");
        } else {
            eprintln!("{name}: {file_errors} error(s), {file_warnings} warning(s)");
        }
    }
    if args.json {
        output::line(&serde_json::to_string(&json)?)?;
    } else if sources.len() > 1 {
        eprintln!(
            "{} file(s): {errors} error(s), {warnings} warning(s)",
            sources.len()
        );
    }
    Ok(if errors > 0 || (args.deny_warnings && warnings > 0) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

/// `path` made absolute against `cwd`, without `.` and `..` components, so that the paths of
/// files and of the configuration compare.
fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    let mut absolute = PathBuf::new();
    for component in cwd.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                absolute.pop();
            }
            component => absolute.push(component),
        }
    }
    absolute
}

/// A diagnostic as `check --json` prints it: `file` (absent for an inline expression), `line`
/// and `column` (1-based, the column in characters), then the diagnostic's own fields.
fn diagnostic_json(
    lines: &report::Lines,
    file: Option<&str>,
    diagnostic: &Diagnostic,
) -> Result<Value> {
    let mut object = serde_json::Map::new();
    if let Some(file) = file {
        object.insert("file".into(), file.into());
    }
    let (line, column) = lines.location(diagnostic.span.start);
    object.insert("line".into(), line.into());
    object.insert("column".into(), column.into());
    if let Value::Object(fields) = serde_json::to_value(diagnostic)? {
        object.extend(fields);
    }
    Ok(Value::Object(object))
}

fn ast(args: AstArgs) -> Result<ExitCode> {
    let (source, name) = args.source.read()?;
    let failed = |err: &jlens_core::Error| {
        eprint!("{}", report::render(&source, &name, &Diagnostic::from(err)));
        Ok(ExitCode::from(1))
    };
    if args.tokens {
        return match jlens_core::debug::tokens(&source) {
            Ok(tokens) => print_json(&tokens).map(|_| ExitCode::SUCCESS),
            Err(err) => failed(&err),
        };
    }
    if args.raw {
        return match jlens_core::debug::raw_tree(&source, args.recover) {
            Ok((tree, errors)) => {
                print_json(&tree)?;
                let lines = report::Lines::of(&source);
                for err in &errors {
                    eprint!("{}", lines.render(&name, &Diagnostic::from(err)));
                }
                Ok(if errors.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                })
            }
            Err(err) => failed(&err),
        };
    }
    let ast = if args.recover {
        jlens_core::parse_recover(&source)
    } else {
        match jlens_core::parse(&source) {
            Ok(ast) => ast,
            Err(err) => return failed(&err),
        }
    };
    print_json(&ast)?;
    let lines = report::Lines::of(&source);
    for diagnostic in &ast.diagnostics {
        eprint!("{}", lines.render(&name, diagnostic));
    }
    Ok(if ast.has_errors() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}
