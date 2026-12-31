// Type-checks the declarations of the package, in `cargo xtask wasm-test`; it is not run.

import init, {
  type AuditResult,
  type Callable,
  type CompletionKind,
  type Completions,
  type Diagnostic,
  type EvaluateOptions,
  type FunctionDeclaration,
  type FunctionInfo,
  type HostFunction,
  type RenameEdit,
  type Renamed,
  type UnsureRename,
  type JlensError,
  type JsonSchema,
  type MissingOverridePath,
  type Read,
  type Reads,
  type Use,
  type Uses,
  type UsesChanges,
  type SchemaSources,
  type LoadReport,
  type UnresolvedRef,
  type UnreadKeyword,
  type OpenTuple,
  type Simplified,
  type JsonType,
  type ResultCheck,
  type ResultType,
  type ServiceOptions,
  type ListedField,
  type Span,
  type ValueCondition,
  type ValueRequest,
  Document,
  Expression,
  LanguageService,
  functions,
  inferSchema,
  missingOverridePaths,
  nativeMemory,
  type NativeMemory,
  parseRecover,
  unionRead,
  unionReads,
  usesChanges,
  schemaReport,
  valueLiteral,
  version,
} from "../pkg/jlens.js";
// The classic script with the .wasm embedded, which declares the global `jlens`.
import "../pkg/jlens.global.js";

export async function check(): Promise<void> {
  await init();
  const v: string = version();

  const expr = new Expression("$sum(items.price)");
  const source: string = expr.source;
  const r1: unknown = expr.evaluate();
  const r2: unknown = expr.evaluate({ items: [] }, { limit: 1 }, { timeout: 100, maxDepth: 50, maxSteps: 1000 });
  const limits: EvaluateOptions = { maxStringLength: 1024, maxArrayLength: 100, maxResultSize: 4096, maxBacktrackStack: 100000 };
  const clock: EvaluateOptions = { now: new Date(0), seed: 7 };
  expr.evaluate(null, null, { ...limits, ...clock, now: "2024-01-02T03:04:05Z" });
  // `null` is as `undefined`, for the options and for each of them.
  const defaults: EvaluateOptions = { timeout: null, maxDepth: null, maxSteps: null, now: null, seed: null };
  expr.evaluate(null, null, defaults);
  expr.evaluate(null, null, null);
  expr.evaluateJson(null, null, null);
  expr.evaluateDocument(Document.fromJson("1", null), null, null);
  expr.evaluateWithAudit(null, null, null);
  expr.evaluateWithAudit(null, null, { level: null, limits: null });
  expr.registerFunction("f", () => 1, null);
  const r3: string | undefined = expr.evaluateJson('{"items": []}');
  const audit: AuditResult = expr.evaluateWithAudit({}, null, {
    level: "full",
    limits: { maxNodes: 100, maxCaptured: 1 << 20 },
  });
  const text: string = audit.explanationText;
  const failed = audit.explanation.lines.filter((l) => l.passed === false).map((l) => l.text);
  const root = audit.audit.root;
  const start: number | undefined = root?.span.start;
  const filterId: string | undefined = root?.filters?.[0]?.checkId;
  const leftUndefined: boolean = root?.undefinedOperands?.[0] ?? false;
  const doc = Document.fromJson("{}");
  const cut = Document.fromJson('{"a": 1}', expr.reads().input);
  cut.free();
  const r4: unknown = expr.evaluateDocument(new Document({ items: [] }), { limit: 1 });
  const r5: unknown = expr.evaluateDocument(doc);
  const contents: unknown = doc.toJSON();
  const held: number = doc.memorySize();
  const memory: NativeMemory = nativeMemory();
  const peak: number = memory.peak;
  doc.free();
  const add: HostFunction = (a: number, b: number) => a + b;
  const r6: unknown = expr.evaluate({}, { add, rate: 0.5 });
  const apply: HostFunction = (f: Callable, x: unknown) => (f.arity > 0 ? f(x) : f());
  const r7: unknown = expr.evaluate({}, { apply });
  expr.registerFunction("tax", (amount: number) => amount * 0.2, "<n:n>");
  expr.registerFunction("now", () => 0);
  const reads: Reads = expr.reads({ add });
  const input: Read | undefined = reads.input;
  const every: true | undefined = unionReads([reads, expr.reads()]).everyBinding;
  const fields = input === true ? [] : Object.keys(input ?? {});
  const either: Read = unionRead([input ?? true, true]);
  const named: string[] = expr.builtins();
  const own: string[] = reads.locals ?? [];
  const type: string = expr.ast().type;
  expr.free();

  try {
    new Expression("(");
  } catch (e) {
    const err = e as JlensError;
    const code: string = err.code;
    const position: number | undefined = err.position;
    console.log(code, position);
  }

  const { ast, diagnostics } = parseRecover("a +");
  const d: Diagnostic | undefined = diagnostics[0];
  const schema: JsonSchema = inferSchema([{ a: 1 }], { a: { description: "A", enum: [1, 2] } });
  const service = new LanguageService({ schema, variables: { limit: { type: "number" }, other: null } });
  const plain = new LanguageService();
  const declared: FunctionDeclaration[] = [{ name: "tax", signature: "<n:n>" }, { name: "now" }];
  const withFunctions = new LanguageService({ schema, functions: declared });
  const completions: Completions = service.complete("a", 1);
  const kinds = completions.items.map((i) => i.kind);
  const value: CompletionKind = "value";
  const request: ValueRequest | undefined = completions.valueRequest;
  const literal: string = valueLiteral("x", request?.quote ?? "'");
  const conditions: ValueCondition[] = request?.conditions ?? [];
  const several: boolean | undefined = request?.inArray;
  const listed: unknown[] = request?.listed ?? [];
  const domain: JsonSchema = inferSchema([{ a: "x" }], {
    a: { "x-jlens-domain": "codes", type: "string", title: "A", "x-jlens-hidden": false, "x-acme-id": 7 },
  });
  // @ts-expect-error: the names of before 0.40 are refused
  inferSchema([{ a: "x" }], { a: { label: "A" } });
  inferSchema([{ a: "x" }], null);
  missingOverridePaths([{ a: "x" }], null);
  schemaReport({}, null);
  valueLiteral("x", null);
  const missing: MissingOverridePath[] = missingOverridePaths([{ a: 1 }], { b: { title: "B" } });
  const meant: string | undefined = missing[0]?.suggestion;
  const hover = service.hover("a", 0)?.contents;
  const uses: Uses = service.uses(new Expression("a = $limit").reads());
  const use: Use | undefined = uses.input?.["a"];
  const required: boolean | undefined = use?.required;
  const least: number | undefined = use?.minItems;
  const digest: string | undefined = use?.omitted?.["enum"] ?? service.fields()[0]?.omitted?.["label"];
  const usesOfLimit: Use | undefined = uses.bindings["limit"]?.["$"];
  const schemaFields: ListedField[] = service.fields();
  const attribute: unknown = schemaFields[0]?.extensions?.["x-attribute-id"];
  const summary: string | undefined = schemaFields[0]?.typeSummary;
  const ofSome: true | undefined = schemaFields[0]?.someValues;
  console.log(attribute, summary, ofSome);
  const renamed: Renamed = service.rename("a.b", { "a.b": "a.c" });
  const edit: RenameEdit | undefined = renamed.edits[0];
  const reason: UnsureRename["reason"] | undefined = renamed.unsure[0]?.reason;
  console.log(renamed.text, edit?.span.start, reason);
  const changes: UsesChanges = usesChanges(uses, plain.uses(new Expression("a").reads()));
  const typesBefore: string[] | undefined = changes.input?.changed?.["a"]?.types?.old;
  const leftOut: string[] | undefined = changes.input?.changed?.["a"]?.omitted;
  const valuesAdded: unknown[] | undefined = changes.input?.changed?.["a"]?.enum?.added;
  const sources: SchemaSources = { uri: "https://example.com/a.json", documents: { "b.json": {} } };
  const located = new LanguageService({ schema: { $ref: "b.json" }, sources });
  const report: LoadReport = schemaReport({ $ref: "c.json" }, sources);
  const unresolved: UnresolvedRef | undefined = report.unresolved?.[0];
  const missingDocument: string | undefined = unresolved?.document;
  const unread: UnreadKeyword | undefined = report.unread?.[0];
  const keyword: string | undefined = unread?.keyword;
  const openTuple: OpenTuple | undefined = report.openTuples?.[0];
  const tuplePlace: string | undefined = openTuple?.place;
  const simplified: Simplified | undefined = report.simplified?.[0];
  const simplifiedPlace: string | undefined = simplified?.place;
  console.log(required, least, digest, usesOfLimit, typesBefore, leftOut, valuesAdded, located, missingDocument, keyword, tuplePlace, simplifiedPlace);
  const options: ServiceOptions = { schema, resultType: ["number", "string"], contextPath: "items[]" };
  const expecting = new LanguageService(options);
  // @ts-expect-error: the arguments are not positional, as they were before 0.35
  new LanguageService(schema, { limit: null });
  // @ts-expect-error: a schema is not the options
  new LanguageService({ type: "object" });
  const none = new LanguageService(null);
  const result: ResultType = expecting.resultType("a");
  const resultTypes: JsonType[] | null = result.types;
  const cause: Span | null = result.undefined;
  const check: ResultCheck | undefined = new LanguageService({ schema, resultType: "boolean" }).resultType("a").check;
  console.log(resultTypes, cause, result.sequence, check, none);
  const help = plain.signatureHelp("$sum(", 5)?.activeParam;
  const catalog: FunctionInfo[] = functions();
  console.log(v, source, r1, r2, r3, r4, r5, contents, r6, r7, withFunctions, every, fields, text, failed, start, filterId, leftUndefined, type, ast.id, d, kinds, value, request, literal, conditions, several, listed, domain, hover, help, catalog);
}

// The global set by jlens.global.js: the module's exports, with `init` for its default export.
export async function checkGlobal(): Promise<void> {
  await jlens.init();
  jlens.initSync();
  const expr: Expression = new jlens.Expression("$sum(items.price)");
  const document: Document = new jlens.Document({ items: [] });
  const v: string = jlens.version();
  const r: unknown = expr.evaluateDocument(document);
  // @ts-expect-error: the global has no default export
  jlens.default;
  // @ts-expect-error: the global is read-only
  jlens.version = () => "";
  console.log(v, r);
}
