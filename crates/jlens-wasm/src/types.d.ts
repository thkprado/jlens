/**
 * Variables and functions an expression is evaluated with: `{limit: 10}` defines `$limit`, and
 * `{rate: (region) => 0.2}` defines `$rate(region)`. Values are converted to JSON; functions are
 * called as host functions (see `HostFunction`).
 */
export type Bindings = Record<string, unknown>;

/**
 * A JavaScript function called from an expression. Arguments are new values, those that JSON has,
 * and the result is converted through JSON: `undefined` stands for undefined, and a function
 * argument arrives as a `Callable`. `this` is `undefined`; use a signature with `-` to receive
 * the context value.
 * Without a signature, `length` tells higher-order functions how many arguments to pass (at most
 * 65,535; a `length` that is not a number of 0 or more counts as 0). An
 * exception it throws is rethrown by the evaluation, with the `position` and `token` of the call
 * when it has none. Returning a promise fails with `U1002`.
 */
export type HostFunction = (...args: any[]) => unknown;

/**
 * A JSONata function passed to a `HostFunction`, such as the lambda in `$retry(function() {...},
 * 3)`. Calling it applies the function, synchronously, with the context value `null`: arguments
 * are converted through JSON, a JavaScript function among them to `undefined`, and the result has
 * the values of JSON. Its errors are thrown as a `JlensError` with their codes, or as the
 * exception a host function threw. `length` is 0 and `arity` is the number of parameters, as in
 * jsonata-js. Valid until the host function returns: calling it later throws `U1005`.
 */
export type Callable = ((...args: any[]) => unknown) & { readonly arity: number };

/**
 * Evaluation guardrails, and the clock and seed that make an evaluation reproducible. Each
 * option is read once, as a property (getters and inherited properties included, `toJSON` not
 * called); `undefined` and `null` mean the default. A number must be finite: `NaN` and
 * `Infinity` throw a `TypeError`, as other invalid values do.
 */
export interface EvaluateOptions {
  /**
   * Maximum duration of one evaluation, in milliseconds (error `D1012`). A host function, a getter
   * or a `toJSON` is not stopped while it runs: the evaluation ends once it returns.
   */
  timeout?: number | null;
  /** Maximum evaluation depth (default 500; error `D1011`). */
  maxDepth?: number | null;
  /**
   * Maximum number of evaluation steps (error `U1006`): each node evaluated, each function
   * called back, each 1,024 steps of compiling or matching a regular expression and each 1,024
   * values a walk over arrays and objects visits. The same expression, input and options take the
   * same steps on every machine and natively.
   */
  maxSteps?: number | null;
  /** Maximum length, in bytes of UTF-8, of a string the evaluation builds (default 256 MiB; error `U1001`). */
  maxStringLength?: number | null;
  /** Maximum number of items of an array the evaluation builds (default 16,777,216; error `U1001`). */
  maxArrayLength?: number | null;
  /**
   * Maximum size of the result as compact JSON text, in bytes (default 256 MiB; error `U1001`).
   * It also limits the arguments of a host function. A value that appears several times counts
   * each time.
   */
  maxResultSize?: number | null;
  /**
   * Maximum number of entries in the backtrack stack of a regular expression's match (default
   * 7,864,320, about five a character for `^(a|b)*$`; error `U1001`).
   */
  maxBacktrackStack?: number | null;
  /**
   * The evaluation's timestamp for `$now()` and `$millis()`: an integer number of milliseconds
   * since the epoch, a valid `Date` or an ISO 8601 timestamp. Default: the system clock.
   */
  now?: number | Date | string | null;
  /** Seed for `$random()` and `$shuffle()`: the same seed gives the same results. */
  seed?: number | null;
}

/** A range of the expression source, in UTF-16 code units (`end` is exclusive). */
export interface Span {
  start: number;
  end: number;
}

/**
 * The error thrown by `new Expression()`, `evaluate()` and `evaluateJson()`. Check it with
 * `err.name === "JlensError"`.
 */
export interface JlensError extends Error {
  name: "JlensError";
  /** The JSONata error code, such as `S0202` or `T2001`. */
  code: string;
  /** Where the error was detected, like jsonata-js: usually just after the offending token. */
  position?: number;
  /** The offending source range, when known. */
  start?: number;
  end?: number;
  /** The token involved, when there is one. */
  token?: string;
  /**
   * The value involved, when there is one, and when the engine can hold its JSON text (a string
   * of 90 MB of `\u0000` is past V8's longest string).
   */
  value?: unknown;
}

/** The fields of a `JlensError`, as reported in an `AuditResult`. */
export interface ErrorInfo {
  code: string;
  message: string;
  position?: number;
  start?: number;
  end?: number;
  token?: string;
  value?: unknown;
}

// ---------------------------------------------------------------------------------------------
// Auditing

/** What an audit records. */
export type AuditLevel = "off" | "decisions" | "full";

/** Bounds on what an audit captures. */
export interface CaptureLimits {
  /** Items kept from an array (and fields from an object) in captured values. Default 10. */
  maxItems: number;
  /** Characters kept from a string, and from an object's key, in captured values. Default 200. */
  maxString: number;
  /** Nesting depth kept in captured values. Default 4. */
  maxDepth: number;
  /** Rejected items kept as samples per filter. Default 5. */
  maxRejected: number;
  /** Nodes recorded in the tree, the root included; past it, a node is dropped, its parent adopting its recorded descendants and filters. Default 10000. */
  maxNodes: number;
  /** Characters of source text kept per node. Default 200. */
  maxSource: number;
  /**
   * Bytes captured in all, about those of the audit's JSON text: the values, and the names, labels,
   * messages and errors of its nodes. Past them each keeps what begins in its first 256 bytes, and
   * `truncated` is set. Default 8388608, 8 MiB.
   */
  maxCaptured: number;
}

/** Options of `evaluateWithAudit`. */
export interface AuditOptions extends EvaluateOptions {
  /** Default `"decisions"`. */
  level?: AuditLevel | null;
  limits?: Partial<CaptureLimits> | null;
}

/** The result of `evaluateWithAudit`. */
export interface AuditResult {
  /** The result; absent when undefined or when the evaluation failed. */
  result?: unknown;
  /** The error, when the evaluation failed. */
  error?: ErrorInfo;
  /** The audit tree. */
  audit: AuditTree;
  /** Why the result was reached. */
  explanation: Explanation;
  /** `explanation` rendered as text, as printed by `jlens eval --explain`. */
  explanationText: string;
}

export interface AuditTree {
  header: AuditHeader;
  /** Absent with level `"off"`. */
  root?: AuditNode;
  nodeCount: number;
  /**
   * Whether nodes were dropped because of `maxNodes`, or to keep the tree within 250 levels, or
   * values and texts were cut short because of `maxCaptured`.
   */
  truncated: boolean;
}

export interface AuditHeader {
  /** `jlens-core` and its version. */
  engine: string;
  /** FNV-1a 64-bit hash of the expression source, in hexadecimal. */
  expressionHash: string;
  /** FNV-1a 64-bit hash of the input document's JSON text, in hexadecimal. */
  inputHash: string;
  /** The evaluation timestamp in ISO 8601, as `Date.prototype.toISOString` writes it. */
  timestamp: string;
  durationMs: number;
  /** The steps the evaluation took, which an evaluation without an audit takes too. */
  steps: number;
  level: AuditLevel;
  /** The result, whole; absent when undefined or when the evaluation failed. */
  result?: unknown;
  error?: { code: string; message: string };
}

export type OutcomeKind = "true" | "false" | "value" | "undefined" | "error";

/** One evaluation of one node. */
export interface AuditNode {
  /** The syntax-tree node id. */
  node: number;
  /** The node type (`binary`, `path`, `function`, ...). */
  kind: string;
  /** The operator, function or variable name. */
  op?: string;
  span: Span;
  /**
   * The node's source text without its comments, the white space between its words collapsed and
   * its line breaks written as escapes, shortened to `maxSource` characters (an ellipsis marks the
   * cut).
   */
  source: string;
  /** Annotation `@label`, `@message` and `@id`. */
  label?: string;
  message?: string;
  checkId?: string;
  /** The context value (level `"full"` only). */
  input?: unknown;
  output?: unknown;
  outcome: OutcomeKind;
  error?: { code: string; message: string };
  /** The compared values, for comparisons, one that was undefined as `null`. */
  operands?: [unknown, unknown];
  /** Which of the compared values were undefined; there when one of `operands` is `null`. */
  undefinedOperands?: [boolean, boolean];
  /** For `and`/`or`: the right side was not evaluated. */
  shortCircuited?: boolean;
  /** For conditionals: the branch taken. */
  branch?: "then" | "else" | "none";
  /** For `$name := value`: the variable bound. */
  binding?: string;
  filters?: FilterAudit[];
  children?: AuditNode[];
}

/** Statistics of a predicate filter. */
export interface FilterAudit {
  node: number;
  /** The predicate's source text, as `AuditNode.source` gives a node's. */
  source: string;
  /** Annotation `@label` and `@id` of the predicate. */
  label?: string;
  checkId?: string;
  tested: number;
  passed: number;
  /** A sample of the items that did not pass. */
  rejected?: unknown[];
}

export interface Explanation {
  /** The result, or the error, as text; past its first 8 MiB, `…` stands for the rest. */
  result: string;
  lines: ExplanationLine[];
}

export interface ExplanationLine {
  depth: number;
  /** `true` for a check that held, `false` for one that failed, `null` otherwise. */
  passed: boolean | null;
  text: string;
  /** The annotation `@message`, shown for failed checks. */
  message?: string;
  /** The syntax-tree node the line is about. */
  node: number;
}

// ---------------------------------------------------------------------------------------------
// The fields an expression reads

/**
 * What an expression reads of a value: `true` for the whole value; an object for only the fields
 * it lists, each with its own `Read` (of an array, its items, each read the same way; of a
 * scalar, the scalar). An empty object needs the value but none of its fields, as `$count` does.
 */
export type Read = true | { [field: string]: Read };

/** What an expression reads of its input and of its bindings, given by `Expression.reads()`. */
export interface Reads {
  /** Absent when the expression does not read its input. */
  input?: Read;
  /**
   * The bindings the expression reads, by name (without the `$`), those it may bind itself among
   * them (`locals`).
   */
  bindings: Record<string, Read>;
  /**
   * The names of `bindings` that the expression binds itself wherever it reads them, though maybe
   * not every time: a label (`@$o`) of a path that may end before it, a variable assigned in a
   * branch. Where it is not bound, such a name is the application's variable: nothing, for an
   * application that has none. The other names are of the application alone. Absent when there is
   * none.
   */
  locals?: string[];
  /** Set when the expression may read any binding whole, as `$eval` can: keep all bindings. */
  everyBinding?: true;
}

// ---------------------------------------------------------------------------------------------
// Parsing

/** A node of the processed syntax tree. The `type` field tells the kind of node. */
export interface AstNode {
  id: number;
  type: string;
  span: Span;
  annotation?: Annotation;
  [field: string]: unknown;
}

/** An audit annotation, read from a `/** ... *\/` comment. */
export interface Annotation {
  label?: string;
  message?: string;
  id?: string;
  description?: string;
  span: Span;
}

export interface Diagnostic {
  severity: "error" | "warning";
  /** A JSONata error code (`S0xxx`) or a jlens warning code (`W0xxx`). */
  code: string;
  message: string;
  span: Span;
}

/** The result of `parseRecover`. */
export interface ParseResult {
  ast: AstNode;
  diagnostics: Diagnostic[];
}

// ---------------------------------------------------------------------------------------------
// Schemas and the language service

/** A JSON Schema document (2020-12). */
export type JsonSchema = boolean | { [keyword: string]: unknown };

/**
 * Where the `$ref`s of a schema lead. jlens never fetches a document: the application gives
 * each one with its URI.
 */
export interface SchemaSources {
  /**
   * The URI of the schema itself, which its `$ref`s are resolved against where no `$id` says
   * otherwise. Without one, a reference to another document is taken as written.
   */
  uri?: string | null;
  /** The other documents, each by its URI. A document is also known by the `$id`s in it. */
  documents?: Record<string, JsonSchema> | null;
}

/**
 * What a `LanguageService` is made from, the one argument of its constructor: the schemas of
 * what the expressions read, and what the expressions are. Every member is optional, and a
 * member the options do not have throws a `TypeError`.
 */
export interface ServiceOptions {
  /**
   * Describes the input documents. Without it, functions and variables are still completed, and
   * no field is warned about.
   */
  schema?: JsonSchema | null;
  /**
   * The bindings the expressions are evaluated with, by name (with or without `$`), each with a
   * schema for its value, or `null` for a value of which nothing is known.
   */
  variables?: Record<string, JsonSchema | null> | null;
  /** The host functions the expressions are evaluated with. */
  functions?: FunctionDeclaration[] | null;
  /**
   * The documents that the `$ref`s of the schemas lead to, those of the variables included, and
   * the URI of `schema`. A `$ref` that is not followed leaves its place unknown, and
   * `schemaReport()` lists those.
   */
  sources?: SchemaSources | null;
  /**
   * The types the result of the expressions is expected to have, as the conditions of a rules
   * engine must give a boolean: one type, or several. `diagnostics()` then warns about a result
   * that never has one of them (`W0212`), may have another type (`W0213`) or may be undefined
   * (`W0214`). `number` accepts an integer too.
   */
  resultType?: JsonType | JsonType[] | null;
  /**
   * The path whose items the expressions are evaluated against, as the body of a step over it,
   * written as `uses()` writes paths (`items[]`, `orders[].items[]`): the item is their context
   * and `%` its parent. A path the schema does not have gives an unknown context, where no field
   * is warned about. Without one, the context is the document.
   */
  contextPath?: string | null;
}

/**
 * What the typing knows of the result of an expression, given by `resultType()`. Offsets are in
 * UTF-16 code units.
 */
export interface ResultType {
  /**
   * The JSON types the result may have when it is defined; `null` when they are not known (a
   * function the expression defines, an object constructor, no schema, a syntax error). An
   * integer is also a number. Several values gathered in an array, as a path over several items
   * gives them, count as an array.
   */
  types: JsonType[] | null;
  /**
   * The operand that may make the result undefined (a field that may be absent, a filter, an
   * array that may be empty, a condition without `else`...); `null` when it is always defined, as
   * far as the typing knows: with `types` unknown, it may be undefined too.
   */
  undefined: Span | null;
  /**
   * The operand that may make the result several values gathered in an array, and one value
   * alone (a step over an array, a filter); `null` when it cannot.
   */
  sequence: Span | null;
  /** How the result compares with the type the service expects; absent when it expects none. */
  check?: ResultCheck;
}

/**
 * How a result compares with the type expected of it: always one of the expected types and
 * never undefined; never one of them, when it is defined; maybe another type, or undefined; or
 * the typing does not know.
 */
export type ResultCheck = "always" | "never" | "maybe" | "unknown";

/**
 * What a load has to tell of its JSON Schema, given by `schemaReport()`: what it did not read,
 * and the tuples it read that say nothing of the items after them.
 */
export interface LoadReport {
  /**
   * The `$ref`s that were not followed, in the order the load met them; absent when every one
   * was. A `$ref` that nothing of the schema leads to is not read, and so not listed.
   */
  unresolved?: UnresolvedRef[];
  /**
   * The keywords that were not read where leaving them out could give a false warning, in the
   * order the load met them; absent when every one was. The schema that has one says nothing of
   * its place. Keywords that only narrow what a place may hold (`not`, `maxLength`) are left
   * out without a word, as they cannot.
   */
  unread?: UnreadKeyword[];
  /**
   * The tuples that say nothing of the items after them, in the order the load met them; absent
   * when there is none. Any item may follow such a tuple, so the items of its array are checked
   * only at a literal index inside it. Unlike the places of the other two lists, these were
   * read: the list tells where a schema may say less than its author meant.
   */
  openTuples?: OpenTuple[];
  /**
   * The schemas read less closely than they are written, in the order the load finished them;
   * absent when every one was read whole. Their shapes repeat a part of their own (the positions
   * of a closed tuple as its items, the other fields of a branch of `allOf` beside each
   * pattern), and the copies of those parts would pass the load's budget, which is in
   * proportion to the schema up to a limit: they are left out, and nothing is warned where they
   * stood.
   */
  simplified?: Simplified[];
}

/** A schema that a load read less closely than it is written. */
export interface Simplified {
  /** Where the schema is, as `UnresolvedRef.place` gives it. */
  place: string;
}

/**
 * A tuple that says nothing of the items after it: `prefixItems`, or `items` as an array until
 * draft-07, with no schema for the rest (`items`, `additionalItems`, `unevaluatedItems`) and no
 * `maxItems` that keeps the array to the tuple. `false` for the rest, or `maxItems`, closes the
 * tuple, and `true` says that it is open on purpose: neither is listed.
 */
export interface OpenTuple {
  /** Where the schema that has the tuple is, as `UnresolvedRef.place` gives it. */
  place: string;
}

/** A keyword that a load did not read: the place of the schema that has it is unknown. */
export interface UnreadKeyword {
  /** Where the schema that has the keyword is, as `UnresolvedRef.place` gives it. */
  place: string;
  /**
   * The keyword: `$dynamicRef` or `$recursiveRef`, which the scope of a validation resolves, or
   * `type` with a name that is not a JSON type.
   */
  keyword: string;
}

/** A `$ref` that a load did not follow: its place in the schema is unknown. */
export interface UnresolvedRef {
  /**
   * Where the `$ref` is written: the URI of its document, as it was given, and a JSON Pointer
   * as its fragment (`#/properties/carrier` in a schema given with no URI).
   */
  place: string;
  /** The `$ref` as written. */
  reference: string;
  /** The `$ref` resolved against its base: the place it names. */
  uri: string;
  /**
   * The URI of the document that was not given, to give in `SchemaSources.documents`. Absent
   * when the document is there and has no such place.
   */
  document?: string;
}

export type JsonType = "null" | "boolean" | "integer" | "number" | "string" | "array" | "object";

/**
 * Settings applied to the value at one path of an inferred schema: a fragment of JSON Schema,
 * with the keywords of the schema `inferSchema` writes. Any other key throws a `TypeError`: the
 * names of before 0.40 (`label`, `hidden`, `domain`) with the keyword that replaced them, and
 * the `x-jlens-` keywords other than these two.
 */
export interface SchemaOverride {
  description?: string;
  /** A short display name. */
  title?: string;
  /** Hide from completion. */
  "x-jlens-hidden"?: boolean;
  enum?: unknown[];
  /**
   * An open domain: an identifier the application fetches the values of. Completion returns a
   * `valueRequest` for it.
   */
  "x-jlens-domain"?: string;
  format?: string;
  /** Replaces the inferred types: one name, or a list for a union, as in JSON Schema. */
  type?: JsonType | JsonType[];
  examples?: unknown[];
  /**
   * An application's own keywords, outside `x-jlens-` (`x-acme-id`): each replaces the keyword
   * of the same name at the path, and the schema written carries it.
   */
  [keyword: `x-${string}`]: unknown;
}

/** `value`: a value of the `enum` or `const` of the left-hand side of `=`, `!=` or `in`. */
export type CompletionKind = "field" | "variable" | "function" | "keyword" | "operator" | "value";

export interface CompletionItem {
  label: string;
  kind: CompletionKind;
  /** The type of a field or variable, the signature of a function. */
  detail?: string;
  /** Markdown. */
  documentation?: string;
  /** The text to insert in place of `Completions.range`. */
  insertText: string;
}

export interface Completions {
  /** The range the chosen item replaces (the word under the cursor, or the whole string literal). */
  range: Span;
  /** Best first. */
  items: CompletionItem[];
  /**
   * Present where a value of an open domain (`x-jlens-domain`) completes the expression: the
   * application fetches the domain's values and offers them beside `items`.
   */
  valueRequest?: ValueRequest;
}

/** A request for the values of an open domain, at the right of `=`, `!=` or `in`. */
export interface ValueRequest {
  /** The domain's identifier, as the schema declares it. */
  domain: string;
  /** The left-hand side's path in the schema, such as `items[].type`; absent for a variable. */
  path?: string;
  /** What is typed so far: the word, or a string literal's text up to the cursor (as written). */
  prefix: string;
  /** The range a value replaces: the same as `Completions.range`. */
  range: Span;
  /** The quote to write a string value with (pass it to `valueLiteral`). */
  quote: '"' | "'";
  /**
   * The fields fixed to literals beside the value, in the order written: the comparisons joined
   * to this one by `and` within the same predicate (or, outside any, the whole expression). A
   * domain whose values depend on another value reads it here, such as the group of
   * `categories[group = 'X' and subgroup = '|']`.
   */
  conditions: ValueCondition[];
  /** Whether the value is an element of the array on the right of `in`: several may be inserted. */
  inArray: boolean;
  /** The literals already in that array, not to offer again; empty outside an array. */
  listed: unknown[];
}

/** A field compared with literals beside a requested value, by `=` or `in`. */
export interface ValueCondition {
  /** The field's path in the schema, as `ValueRequest.path` writes it. */
  path: string;
  /** The literal it is compared with, or those of the array it is in. */
  values: unknown[];
}

export interface Hover {
  range: Span;
  /** Markdown. */
  contents: string;
}

export interface SignatureHelp {
  /** The function name, with `$`. */
  name: string;
  signature: string;
  params: string[];
  /** The parameter being edited (0-based). */
  activeParam: number;
  summary: string;
}

export type FunctionCategory =
  | "string"
  | "numeric"
  | "aggregation"
  | "boolean"
  | "array"
  | "object"
  | "higher-order"
  | "date-time"
  | "encoding"
  | "misc";

/** A host function declared to the language service, completed like a built-in function. */
export interface FunctionDeclaration {
  /** The name, with or without `$`. */
  name: string;
  /** The signature, such as `<n-n?:n>`. */
  signature?: string;
  /** Parameter names, without `$`, shown by signature help. */
  params?: string[];
  summary?: string;
}

export interface FunctionInfo {
  /** The name, without `$`. */
  name: string;
  signature: string;
  params: string[];
  category: FunctionCategory;
  summary: string;
}

/**
 * What a schema says of one value an expression reads: an entry of `Uses`, by its path. A
 * member that is not set is absent.
 */
export interface Use {
  /**
   * The schema says nothing of this path: there is no schema for the value, or the field is not
   * one of those it declares. Nothing else is set then, but `whole`, and `required` for a field
   * that the object may have all the same.
   */
  unknown?: true;
  /**
   * The expression reads the value whole (`*`, `**`, `$eval`, an operand, the result), not only
   * some of its fields: every path the schema has under this one is in the answer too.
   */
  whole?: true;
  /** The types the schema gives the value. */
  types?: JsonType[];
  /** The values the schema lists for it. */
  enum?: unknown[];
  /**
   * The enumeration is closed: declared, not inferred from samples, and with no open domain, so
   * that a value outside it is warned about (`W0206`).
   */
  closed?: true;
  /** The open domain of the value (`x-jlens-domain`). */
  domain?: string;
  /** The string format of the value. */
  format?: string;
  /**
   * Whether the object that holds the field requires it: `false` for one that the schema does not
   * name and the object may have. Absent for a field that the object does not have (`W0201`), and
   * for a path that is not a field: the value itself, the items of an array. A field is always
   * there only when the fields on its way, which have their own paths, are required too, and the
   * arrays among them always have an item.
   */
  required?: boolean;
  /** The fewest items the array has; absent when it may be empty, or is not one. */
  minItems?: number;
  /**
   * What is left out of this entry, as an answer that says at each path what a definition says once
   * may be much larger than the schema: the members, by name (`enum`, `domain`, `format`), each with
   * a digest of what it says. Two entries with the same digest say the same. At `$`, `paths` tells
   * that not every path is in the answer, with a digest of the whole schema.
   */
  omitted?: Record<string, string>;
}

/**
 * A field of the schema of a service's input, or another value it describes, as
 * `LanguageService.fields()` lists it.
 */
export interface ListedField {
  /**
   * The path, written as `uses()` writes it: `$` for the value itself, `items[]` for the items of
   * `items`, a name that is not a plain one between backquotes.
   */
  path: string;
  /** The types as completion and hover give them (`array<object>`, `string | null`); `unknown` when the schema gives none. */
  typeSummary: string;
  /**
   * What this tells is of some of the values only, as nothing tells what they all are: another may
   * be anything, and no warning is given for it.
   */
  someValues?: true;
  /** The types the schema gives the value; absent when it gives none. */
  types?: JsonType[];
  /** Whether the object that holds the field requires it; absent for the value itself and the items of an array. */
  required?: boolean;
  /** Its short display name (`title`). */
  label?: string;
  /** What it means. */
  description?: string;
  /** The values the schema lists for it. */
  enum?: unknown[];
  /** The enumeration is closed, as `Use.closed` tells. */
  closed?: true;
  /** Its open domain (`x-jlens-domain`). */
  domain?: string;
  /** Its string format. */
  format?: string;
  /**
   * Its own `x-` keywords, as written, which jlens does not read (an application's key for the
   * field): those of its place first, then those of the definitions it refers to.
   */
  extensions?: Record<string, unknown>;
  /**
   * What is left out of this entry, as `Use.omitted` tells: `label`, `description` and `extensions`
   * too, of which those of its place that are short are kept.
   */
  omitted?: Record<string, string>;
}

/**
 * What an expression uses of the schema of its input and of each variable, given by
 * `LanguageService.uses()`: kept beside the expression, it tells with `usesChanges()` whether
 * anything the expression uses changed in a new version of the schema.
 *
 * Each value read is an object from paths to what the schema says there. In a path, `$` is the
 * value itself, `items[].type` the field `type` of the items of `items`, and a name that is not
 * a plain one is written between backquotes. Every value on the way to a field read has its own
 * path, and so do the items of an array. What the schema describes without a name has one too:
 * `prices.*` for the fields that `prices` does not list and may have, `headers./^x-/` for those
 * whose name a pattern matches, and `point[0]` for the item at a position of a tuple. Paths and
 * names are in order, so that two equal answers have the same JSON text.
 *
 * A new version of jlens may tell more of one schema: compare the answers of one version.
 */
export interface Uses {
  /** Absent when the expression does not read its input. */
  input?: Record<string, Use>;
  /**
   * What the expression uses of each variable it reads, by name (without the `$`). The host
   * functions declared to the service are left out, and so are the names that the expression
   * binds itself wherever it reads them (`Reads.locals`), unless a variable is declared with that
   * name.
   */
  bindings: Record<string, Record<string, Use>>;
  /**
   * Set when the expression may read any variable whole, as `$eval` can: every variable declared
   * with a schema is then in `bindings`, whole.
   */
  everyBinding?: true;
}

/**
 * A member that changed: what the old schema said and what the new one says, each absent when
 * that schema said nothing.
 */
export interface Change<T> {
  old?: T;
  new?: T;
}

/**
 * An enumeration that changed. The two are compared as sets: the order of the values and a
 * value listed twice change nothing.
 */
export interface EnumChange {
  /** The values the old schema listed; absent when it had no enumeration. */
  old?: unknown[];
  /** The values the new schema lists; absent when it has no enumeration. */
  new?: unknown[];
  /** The values that only the new schema lists, in its order. */
  added?: unknown[];
  /** The values that only the old schema listed, in its order. */
  removed?: unknown[];
}

/**
 * What changed in what the schemas say of one path: a member for each one of `Use` that
 * changed. A field that the new schema no longer declares has `unknown` changed, with every
 * member the old schema gave it.
 */
export interface UseChanges {
  unknown?: Change<boolean>;
  /** The two answers of one expression do not differ in it. */
  whole?: Change<boolean>;
  /** Compared as sets. */
  types?: Change<JsonType[]>;
  enum?: EnumChange;
  closed?: Change<boolean>;
  domain?: Change<string>;
  format?: Change<string>;
  required?: Change<boolean>;
  minItems?: Change<number>;
  /**
   * The members that changed and that one of the answers leaves out (`Use.omitted`): what each schema
   * says is not told, but that they do not say the same is. At `$`, `paths` tells that not every path
   * is in the answers, and that the schema changed: maybe at one that is not.
   */
  omitted?: string[];
}

/** What changed in the paths an expression reads of one value. Empty members are absent. */
export interface PathChanges {
  /**
   * The paths that only the new answer has, with what the new schema says there: a field added
   * under a value the expression reads whole.
   */
  added?: Record<string, Use>;
  /** The paths that only the old answer has, with what the old schema said there. */
  removed?: Record<string, Use>;
  /** The paths that both answers have, and of which the schemas do not say the same. */
  changed?: Record<string, UseChanges>;
}

/**
 * What changed in what an expression uses between two schemas, given by `usesChanges()`. Each
 * member is absent when nothing changed there: `{}` says that nothing the expression uses
 * changed.
 */
export interface UsesChanges {
  input?: PathChanges;
  /**
   * By variable; only the variables with a change. A variable that only one answer has comes
   * with all its paths added or removed.
   */
  bindings?: Record<string, PathChanges>;
  /** Present when the two answers differ in it, which those of one expression do not. */
  everyBinding?: Change<boolean>;
}

// ---------------------------------------------------------------------------------------------
// Classes and functions with optional arguments (declared here so that the arguments are optional)

/**
 * A compiled JSONata expression. Compile once, then evaluate against any number of documents.
 * Call `free()` when it is no longer needed: the garbage collector frees it late, and never while
 * a function registered on it refers to it (`registerFunction`).
 */
export class Expression {
  /** Compiles a JSONata expression. Throws a `JlensError` on syntax errors. */
  constructor(source: string);
  /** The source text of the expression. */
  readonly source: string;
  /**
   * Evaluates the expression against `input`, a JSON-compatible value (`undefined` means no
   * input document). Returns `undefined` when the result is undefined; throws a `JlensError`
   * when the evaluation fails.
   */
  evaluate(input?: unknown, bindings?: Bindings | null, options?: EvaluateOptions | null): unknown;
  /**
   * Like `evaluate`, with the input document and the result as JSON text. This avoids
   * converting large documents to and from JavaScript objects. The fields of the input that the
   * expression does not read with `bindings` (`reads(bindings)`) are skipped while parsing, checked
   * as JSON syntax only.
   */
  evaluateJson(
    input?: string | null,
    bindings?: Bindings | null,
    options?: EvaluateOptions | null,
  ): string | undefined;
  /**
   * Evaluates the expression against a `Document` converted beforehand, which avoids converting
   * the input on every call. Use it to evaluate several expressions against one document.
   */
  evaluateDocument(
    document: Document,
    bindings?: Bindings | null,
    options?: EvaluateOptions | null,
  ): unknown;
  /**
   * Evaluates the expression and records how the result was reached. Evaluation errors are
   * reported in the returned `error`, not thrown; an exception of a host function is reported
   * with its `code` (or its `name`) and its `message`. Throws a `JlensError` (`D1011`) when the
   * engine's stack has no room to write the audit, which nests as deep as the values it holds.
   */
  evaluateWithAudit(
    input?: unknown,
    bindings?: Bindings | null,
    options?: AuditOptions | null,
  ): AuditResult;
  /**
   * Makes `implementation` available as `$name` in every evaluation, as jsonata-js does. With a
   * `signature` (such as `<n-n?:n>`), arguments are checked before each call, as for built-in
   * functions. A function of the same name in the bindings takes precedence. Throws a
   * `JlensError` when the signature is invalid, and a `TypeError` when `implementation` is not
   * a function. A function registered during an evaluation serves the next ones.
   *
   * The expression keeps the function until it is freed. One that refers to the expression, as by
   * the `this` of an object that holds both, keeps the garbage collector from ever freeing it:
   * call `free()`, or give the function in the bindings of each evaluation.
   */
  registerFunction(name: string, implementation: HostFunction, signature?: string | null): void;
  /**
   * The fields of the input and of the bindings the expression reads: an input cut down to them
   * gives the same result. The functions in `bindings`, and those registered on the expression,
   * read only their arguments, and are all there are: any other variable is a value. Without
   * `bindings` it may be a function too, and a call that may reach one reads its context whole.
   * Throws a `JlensError` (`D1011`) for an expression nested deeper than the engine's stack has
   * room to follow, as where the JavaScript that calls has taken most of it.
   */
  reads(bindings?: Bindings | null): Reads;
  /**
   * The built-in functions the expression names, without the `$`, sorted and each once: an
   * application that allows only some functions refuses the expressions that name others. A
   * name counts wherever it is a variable, called or not (`$map(xs, $string)` names `string`,
   * `($f := $max; $f(a))` names `max`), and where a variable or a binding of the same name
   * takes the built-in's place. An expression that names `eval` may call any built-in, which
   * only a binding of its name refuses there.
   */
  builtins(): string[];
  /**
   * The processed syntax tree, as plain objects. Throws a `JlensError` (`D1011`) for one nested
   * deeper than the engine's stack has room to write, as `reads()`.
   */
  ast(): AstNode;
  /**
   * Releases the compiled expression: at once, or when the evaluation ends that it is called from
   * (by a host function, a getter of the input or a `toJSON` it calls). The expression then throws
   * a `TypeError` when it is called, and freeing it again does nothing.
   */
  free(): void;
  [Symbol.dispose](): void;
}

/**
 * A JSON document converted once into jlens's internal representation. Evaluating against a
 * `Document` (`expr.evaluateDocument(doc)`) skips converting the input on every call.
 */
export class Document {
  /** Converts a JSON-compatible value. */
  constructor(input: unknown);
  /**
   * Parses JSON text. Throws a `TypeError` when it is not valid JSON. With `read` (the `input`
   * of `reads()` or of `unionReads()`), the fields it leaves out are skipped, checked as JSON
   * syntax only, and the document serves the expressions it comes from as the whole one would.
   */
  static fromJson(text: string, read?: Read | null): Document;
  /**
   * The document as a JavaScript value. `JSON.stringify` calls it, so that a `Document` given
   * where a value is expected (the input of `evaluate`, a binding) reads as its contents. Throws a
   * `JlensError` (`D1011`) for one nested deeper than the engine's stack has room to write, as
   * where the JavaScript that calls has taken most of it.
   */
  toJSON(): unknown;
  /**
   * The bytes the document holds in the module's memory: its arrays, objects, keys and strings,
   * as asked of the allocator. It walks the document, in about a quarter of the time its
   * conversion took, and throws as `toJSON()` does. A document holds no text beside them.
   */
  memorySize(): number;
  /**
   * Releases the document: at once, or when the evaluation ends that reads it and that it is
   * called from (by a host function). The document then throws a `TypeError` when it is called or
   * given to `evaluateDocument`, and freeing it again does nothing.
   */
  free(): void;
  [Symbol.dispose](): void;
}

/** The module's memory, as `nativeMemory()` reads it. */
export interface NativeMemory {
  /** The bytes of the module's WebAssembly memory now. */
  current: number;
  /** The most bytes it has held: the same, as a WebAssembly memory never shrinks. */
  peak: number;
}

/**
 * The module's memory: its WebAssembly memory, which holds everything the package allocates,
 * documents included, and grows as they need, never shrinking.
 */
export function nativeMemory(): NativeMemory;

/**
 * Completion, diagnostics, hover and signature help for expressions over documents described by
 * a JSON Schema.
 */
export class LanguageService {
  /**
   * A service made from one object of options, each optional: `new LanguageService({ schema })`.
   * With no options, functions and variables are still completed. Throws a `TypeError` for
   * options not in their form, and for a call in the form before 0.35, whose arguments were
   * positional: a schema in place of the options, or more than one argument; and a `JlensError`
   * (`D1011`) for a schema nested deeper than the engine's stack has room to read.
   *
   * An `offset` is in UTF-16 code units, a number that is whole and from 0; past the end of the
   * text, it is the end. Any other offset (`-1`, `1.5`, `NaN`, `null`, `"3"`) throws a
   * `TypeError`.
   */
  constructor(options?: ServiceOptions | null);
  /** Suggestions for the word at `offset`, and the range they replace. */
  complete(text: string, offset: number): Completions;
  /** Syntax errors, and references to fields the schema does not have. */
  diagnostics(text: string): Diagnostic[];
  /** The type and description of what is under `offset`, if anything. */
  hover(text: string, offset: number): Hover | undefined;
  /**
   * What the typing knows of the result of `text`: the types it may have, and whether it may be
   * undefined or several values, with the operand that makes it so; with `check` when the
   * service expects a result type. A text with a syntax error has unknown types: its errors are
   * in `diagnostics()`.
   */
  resultType(text: string): ResultType;
  /** The parameters of the function call around `offset`, if any. */
  signatureHelp(text: string, offset: number): SignatureHelp | undefined;
  /**
   * What an expression uses of the schemas of the service, from its `reads()`: for each field it
   * reads of its input and of the variables declared, what the schema says there. It follows the
   * reads, an upper bound: the fields the expression names, those of a predicate included, and
   * the whole value where the analysis cannot follow it (`*`, `**`, `$eval`, a host function
   * that may read its context), with every path the schema has under it. Throws a `TypeError`
   * when `reads` is not in the form `reads()` returns.
   */
  uses(reads: Reads): Uses;
  /**
   * The fields of the schema of the service's input, and the other values it describes, each
   * with what completion and hover tell of it, in the order of their paths: what an application
   * needs to build its own list of attributes, or to match the fields of two versions of a
   * schema, without walking it. A hidden field (`x-jlens-hidden`) and what is under it are left
   * out; a recursive schema is listed down to where it repeats. Empty without a schema.
   */
  fields(): ListedField[];
  /**
   * Renames fields of the input in an expression: given a table of paths, each old path to its
   * new one, written as `uses()` writes them (`lines[].sku`), it replaces each step that reads a
   * renamed field, found as `uses()` finds the fields an expression reads, and keeps the rest of
   * the text as written. A relative path in a predicate and a parent kept in a variable are
   * renamed; the same name under another parent is left alone. An entry renames the last name of
   * its path; a field under a renamed parent follows it, and an entry for it gives it under the
   * new parent: a table built from the two versions' `fields()`, matched by a key of the
   * application's in `extensions`, fits. Where it cannot be sure, the text is left as it is and
   * the place listed in `unsure`. Variables' fields are not renamed. Throws the expression's
   * error when `text` does not compile, and a `TypeError` when `renames` is not a table of
   * renames: a path it cannot read, a field moved to another parent, renamed twice, two renamed
   * to the same path, a name holding a backquote.
   *
   * `fields()` does not list every place of a field: one under a definition that refers to itself
   * is listed once, and one in an object that the schema describes without naming it is not. A
   * step that reads the field at a place without an entry keeps the old name, and `unsure` does
   * not tell it: what the new text uses of the new version does, as `unknown`.
   */
  rename(text: string, renames: Record<string, string>): Renamed;
  /** Releases the service, which then throws a `TypeError` when it is called. */
  free(): void;
  [Symbol.dispose](): void;
}

/** An expression with fields renamed, as `LanguageService.rename()` gives it. */
export interface Renamed {
  /** The rewritten text: the expression's own, with the edits made. */
  text: string;
  /** Each name replaced, in the order of the text. */
  edits: RenameEdit[];
  /**
   * The places the rename cannot be sure of, in the order of the text, where the text is left as
   * it is: a field renamed there may be read where no step names it, or named as data.
   */
  unsure: UnsureRename[];
}

/** A name replaced by `LanguageService.rename()`. */
export interface RenameEdit {
  /** The name in the expression, with its backquotes, in UTF-16 code units. */
  span: Span;
  /** What replaces it: the new name, between backquotes when it is not a plain one. */
  text: string;
}

/** A place `LanguageService.rename()` cannot be sure of. */
export interface UnsureRename {
  /** The operand in the expression, in UTF-16 code units; the whole text for `lost`. */
  span: Span;
  /** The value used whole, or the renamed field, as `uses()` writes paths; `$` for `lost`. */
  path: string;
  /**
   * `whole`: a value that holds a renamed field is used whole (given to a function such as
   * `$keys`, `$sift` or the application's, iterated by `*` or `**`, an operand); `string`: a
   * renamed field is named by a string given to `$lookup`; `mixed`: the step reads a renamed field
   * and another one; `lost`: the analysis gave up on part of the expression (`$eval`...).
   */
  reason: "whole" | "string" | "mixed" | "lost";
}

/**
 * What any of several expressions reads: an input cut down to the union gives each of them its
 * result. Throws a `TypeError` when an item is not in the form `reads()` returns.
 */
export function unionReads(reads: Reads[]): Reads;

/**
 * What several expressions read of one value: the union of `Read`s, such as one expression's
 * `input` and another's binding. `true` absorbs any read, and fields read by several reads unite
 * their reads; no reads give `{}`, which unites with any read to that read. Throws a `TypeError`
 * when an item is not a `Read`.
 */
export function unionRead(reads: Read[]): Read;

/**
 * What a load of `schema` does not read, with the documents that `sources` gives: the `$ref`s
 * it does not follow. A `LanguageService` made of the same schema and sources leaves their
 * places unknown, so that nothing is warned under them. Throws a `TypeError` for a document
 * that is not a schema, or sources not in their form, and a `JlensError` (`D1011`) as the
 * constructor of `LanguageService` does.
 */
export function schemaReport(schema: JsonSchema, sources?: SchemaSources | null): LoadReport;

/**
 * What changed between two answers of `LanguageService.uses()` for one expression: that of the
 * schema it was written against, which may be one kept as JSON, and that of a new version. It
 * tells the paths added, removed and changed, and what changed in each; `{}` when nothing the
 * expression uses changed. Types and enumerations are compared as sets. Throws a `TypeError`
 * when an answer is not in the form `uses()` returns.
 */
export function usesChanges(old: Uses, current: Uses): UsesChanges;

/**
 * Infers a JSON Schema (2020-12, with `x-jlens-*` annotations) from sample documents.
 * `overrides` adds titles, descriptions, allowed values and hidden fields by path, such as
 * `"items[].type"`.
 * Paths missing from the samples are declared; a malformed path or override, or a path of more
 * than 64 steps, throws a `TypeError`. The schema describes 64 levels of fields and items, those
 * a `LanguageService` reads: what is deeper in a sample is left unknown. Throws a `JlensError`
 * (`D1011`) for samples nested deeper than the engine's stack has room to read.
 */
export function inferSchema(
  samples: unknown[],
  overrides?: Record<string, SchemaOverride> | null,
): JsonSchema;

/** An override path the samples lack (see `missingOverridePaths`). */
export interface MissingOverridePath {
  /** The path, as the overrides wrote it. */
  path: string;
  /** An existing path it most likely meant, such as `items[].type` for `items.type`. */
  suggestion?: string;
}

/**
 * The paths of `overrides` that the samples lack, in path order: the fields `inferSchema`
 * declares for them. A field may be declared on purpose, but a misspelt path does the same, so
 * show them as warnings. Throws as `inferSchema` does for invalid samples or overrides; the
 * paths it refuses are left out.
 */
export function missingOverridePaths(
  samples: unknown[],
  overrides?: Record<string, SchemaOverride> | null,
): MissingOverridePath[];

/**
 * `value` as a JSONata literal, to insert in place of a `ValueRequest`'s range: a string in
 * `quote` when it can be, other values as JSON. Throws a `TypeError` for another quote, or a value
 * without a JSON form (`undefined`, a function).
 */
export function valueLiteral(value: unknown, quote?: '"' | "'" | null): string;
