# 0025 — A `$ref` to another document: the application gives the documents, and the load reports what it did not follow

**Status:** Accepted.

## Context

Until 0.32 `jlens-schema` followed a `$ref` only as a JSON Pointer into its own document
(`#`, `#/$defs/…`). Any other failed the load whole with `cannot resolve $ref`: a schema split
into files, one that names its parts by `$id` or `$anchor`, or one with a single `$ref` to a
definition that was removed. An application that checks stored expressions against a schema
that another system sends (roadmap 0.33) then had nothing to check them against.

Loading such a schema also met an old bug. The target of a `$ref` that is not recursive is
copied in the place of each `$ref` ([ADR 0024](0024-recursive-schemas.md)), so definitions that
each refer twice to the next double at each level: 20 levels, a document of 1.9 KB, loaded in
2.2 s, and 30 would not end. A document from another system must not be able to do that.

## Decision

1. **jlens never fetches a document.** The application gives each one with its URI
   (`SchemaLoader::document`), and the load reads only what it was given. A library that opens
   a URL found in its input would give whoever writes a schema a request from the application's
   network, and a load whose result depends on the network is not the same twice.
2. **A `$ref` is resolved as JSON Schema 2020-12 says.** Its base is the `$id` of the nearest
   schema around it that has one, itself resolved against the one above, and at last the URI
   the document was given with (`SchemaLoader::load_at`), or none. A document is known by the
   URI it was given with and by each `$id` in it. The fragment is a JSON Pointer from the
   schema the rest of the URI names, or the `$anchor` of a schema in it; an `$id` that is a
   fragment alone (`"$id": "#name"`) is read as an anchor, as it was until draft-07. Two URIs
   are the same when their texts are equal once resolved (RFC 3986, section 5.2): nothing is
   normalized but the dot segments of a path. A base may be relative or empty: with no `$id`
   and no URI, `common.json#/$defs/person` is a place of the document given as `common.json`.
3. **A `$ref` that cannot be followed leaves its place unknown, and the load goes on.** The
   place refers to a definition the schema does not have, named by the resolved URI, which
   [ADR 0024](0024-recursive-schemas.md) already reads as unknown: nothing is completed and
   nothing is warned under it, whatever keywords are beside the `$ref` or merged with it by
   `allOf`, `anyOf` or `oneOf`, since the missing schema could declare any field. What an
   expression uses marks the place unknown, so giving the document later shows as a change.
   `Schema::to_json_schema` writes such a reference back as the `$ref` it was resolved to.
4. **The load reports what it did not follow** (`LoadReport`), beside the schema: for each
   `$ref`, its place (the document's URI and a JSON Pointer), its text, the URI it resolves to,
   and the document that was not given, or none when the document is there without that place.
   `LoadReport::documents` lists the documents to give. Only the `$ref`s the load met are
   reported: one under a definition that nothing leads to is not read. The report is a struct
   that may grow: the keywords the load does not read are to be reported the same way
   (roadmap 0.34).
5. **A load is bounded by the size of its documents.** Before reading a shape, the load counts
   the JSON values it would read, each target once for each `$ref` to it. Within the budget, 16
   times the values of the documents and no less than 100,000, every `$ref` that is not
   recursive is copied in place, as before. Past it, each target that would read more than its
   share, the budget divided by the number of `$ref`s, is kept once as a definition, as a
   recursive one is; the load then reads no more than the documents' values plus the budget.
   Failing the load instead was dropped: the schema is valid, and a definition serves it.
   Since 0.39 #48 a value weighs the text a shape keeps of it as well (its `description`, its
   `enum`, an extension's value), 256 bytes as one value, in the documents' size and in each
   copy: a schema of few values with long texts, copied often, took gigabytes.
   Since 0.40 #72 the names of fields tested against the patterns of `patternProperties` count too,
   by the steps each match takes, 128 to a value: a schema of 29 KB with 800 patterns copied little
   and took 1.9 s.
   Since 0.40 #75 the budget has a ceiling, half a million values over those of the documents. With
   none, the memory it allowed grew with them, to some 1,600 times their text: a schema of 1.4 MB
   made to spend it held over a gigabyte. Of the 28 real schemas looked at, three read again a
   hundred thousand values or more: Vega-Lite's is read otherwise under 373,000, Azure Pipelines'
   under 313,000, and Renovate's, which leads back to itself, takes what it is given and answers the
   same with 200,000. And all that a copy makes or looks at weighs in it, whether or not a schema
   stands for it: a field that is required and not listed, or whose schema is `true`, a pattern
   whose schema is `true`, the name of an application's keyword, a name required twice. A thousand
   `$ref`s to an object of a thousand such fields, 34 KB, held a gigabyte and weighed nothing.
   Since 0.40 #77 the texts a load makes are bounded too. A document writes a long `$id`, the name
   of a field or that of a definition once, and each place that needs one had a copy, which weighed
   nothing: the URI of each `$ref` under the `$id`, the place of each thing the report names, the
   name by which each place refers to a definition. 307 KB of schema held 1.8 GB. The load keeps
   each URI once and tells it by a number, and makes the place of what it reports alone. What must
   be made for each place, the URI of a `$ref` to nothing and the texts of the report, weighs 256
   bytes as a value, in a pool of its own as large as the budget: 25.6 MB at least, and at most 128
   MB over the 256 bytes of each value. Past it, a text of the report keeps its two ends, and a
   `$ref` or an `$id` whose URI has no room leaves its place unknown, as one that leads nowhere
   does, under the name `#/…`. A text of up to 256 bytes weighs nothing, as the value it is for is
   counted, and the name of a definition, which every place that refers to it repeats, has no more:
   a longer one keeps its two ends. Failing the load was dropped here too, and so was sharing the
   names between the places, as `Shape::references` is a public list of texts. In 28 real schemas
   the longest name of a definition has 88 bytes, and the longest text of a report 107.
   Since 0.40 #79 all that a load reads again counts, so that the bound above, the documents'
   values plus the budget, holds for any schema. Two readings had escaped it. The target of a
   `$ref` with a keyword beside it (`required`, `type`) is copied while the budget lasts, and past
   it is a definition, read once more with all that its own `$ref`s copy: 2 KB of definitions that
   each refer twice to the next, reached by one such `$ref`, took 2.8 GB in `jlens check`. That
   reading of each target now counts before any is copied. And a target written inside others was
   read again with each of them that was a definition: 60 objects, one inside another, each with a
   `$ref` to it and the last with 30,000 fields, 800 KB, took 2.2 GB, and take 81 MB. Each value now
   counts once, where it is written, and the share of a target is the budget divided by the `$ref`s
   and the targets written inside others. One that reads more than its share is read once: the
   place where it is written refers to its definition, as its `$ref`s do. So does the document, the
   definition `#` past the budget where a `$ref` would have it read twice. What was read once and
   looked at many times had no bound either: a place with a keyword beside its `$ref` followed the
   chain of `$ref`s that it begins, to tell whether it leads back to what is being copied, and
   20,000 places with a chain of as many, 1.6 MB, took 17 s. It now looks at the chain's end alone.

## Consequences

- `Schema::from_json_schema` no longer fails for a `$ref` it cannot follow; it loads with no
  other document and drops the report. The two failures left are a document that is not a
  schema and one nested more than 64 levels deep. (Since 0.40, also a value the schema keeps, one
  of `enum`, `const`, `examples` or an application's keyword, nested more than 64 levels deep: a
  schema is cloned, compared and written by code the compiler derives, which recurses by the
  value's depth.)
- A `$ref` inside a schema with its own `$id` is now resolved against that `$id`: a pointer
  starts at that schema, not at the document's root. Bundled schemas, which embed each document
  with its `$id`, depend on it.
- A property named `$ref`, `$id` or `enum` is a property: the load tells a map of schemas
  (`properties`, `$defs`, `definitions`, `patternProperties`, `dependentSchemas`) from a schema,
  and reads no schema under `enum`, `const`, `examples` and `default`.
- A schema past the budget has definitions that are not recursive. Their places differ from a
  copy in what ADR 0024 lists: the keywords beside the `$ref` count only with a `type`, an
  override through one changes every place that refers to it, and under a value read whole,
  what is under one is listed once. Written back and read again, such a schema may copy in
  place what it kept, and answers the same. (Since 0.40 #79 the place where a target is written
  inside another may be one of them: a branch of `allOf` is then read as a `$ref` to it is. The
  definition and what is beside it are two shapes, where a copy is merged with it, so an expression
  may be warned of a field that the whole schema leaves unknown. Since 0.41 #16 it is not: what a load
  past its budget says of a place holds for every value of it, as what a whole load says does, and a
  place that it left out is unknown whatever another schema says of it.)
- The budget's worst case, a schema just under it, loads in about 40 ms (a doubling of 14
  levels; Ryzen, release build); the same schema with 20, 30 or 400 levels loads in 3 to 4 ms.
  (That is the least budget, of a small schema. At the ceiling, since 0.40 #75, the schemas made to
  spend it take 0.2 to 0.9 s and 130 to 350 MB, by their form, and one of 10 MB that spends it both
  in its `$ref`s and in the parts its shapes repeat, 1.9 s and 840 MB.)
- `$dynamicRef`, `$recursiveRef` and the `id` of draft-04 are not read; the survey of the
  keywords jlens ignores is roadmap 0.34.
- The packages over `jlens-schema` (the CLI, the language server, the WebAssembly and Java
  packages, the C API) load such schemas at once, as they call `Schema::from_json_schema`.
  Giving them the documents and the report is a separate item of the roadmap.

## Results: the documents and the report at every end (0.33 #10)

- **One JSON form of the report**, that of `LoadReport`: `{"unresolved": [{"place",
  "reference", "uri", "document"}]}`, `document` absent when the document is there without
  the place, and `{}` when every `$ref` was followed. 0.34 #10 added a second member,
  `"unread": [{"place", "keyword"}]`, the keywords not read whose places are left unknown, and
  0.35 #6 a third, `"openTuples": [{"place"}]`, the tuples that are read and say nothing of
  the items after them. `fixtures/uses/cases.json` has, under
  `references`, a schema of two documents, its report with the other document and alone, and
  for two expressions what each uses and what giving the document changes; the Rust crate,
  the C API, the Java package, the WebAssembly package and the CLI each answer it.
- **The C API**: `jlens_schema_new` takes a second buffer, the sources (0 for none): the JSON
  object `{"uri": …, "documents": {uri: buffer}}`, each document in a buffer of its own, named
  by its handle as a variable's schema is in a service's declarations
  ([ADR 0023](0023-schema-through-the-c-api.md)). Inlining the documents in the sources would
  make the host write one JSON text out of several, and a document that is not JSON would
  fail as the sources. `jlens_schema_report` replies with the report of a schema, which is
  kept with it. Sources not in their form fail with `U2005` and the token `sources`.
- **Java**: `Schema.loader()` with `uri`, `document` and `load`; `Schema.fromJson` is the load
  with no document. `unresolved()` is a list of `UnresolvedRef` records and
  `missingDocuments()` the documents to give. The report is read once, when the schema is
  made: one more call for each schema, and none after, nor after the schema is closed.
- **The WebAssembly package** has no schema object: `LanguageService` takes the sources as its
  fourth argument, `{ uri, documents }`, and `schemaReport(schema, sources)` gives the report
  of one schema. The documents serve the schemas of the variables too; `uri` is that of the
  input's schema.
- **The CLI and the language server read files, never the network.** A document is read from
  the file at the same relative path from the schema's file as between the two URIs: that of
  the document, and the schema's `$id` or else the URI of its file. So `common.json` beside the
  schema is found whether the schema has an `$id` on some host or none, and a document on
  another host, or with a query, is not read. `..` is allowed: the schemas are the user's own
  files, and what is read is used only as a schema. (0.39 #50: an absolute path is not, in
  `jlens.json`'s `schema` nor as a `$ref` to a `file:` document, nor a drive, a share or a
  device, so that a repository cannot make the server open a network share; one schema reads
  at most 64 MiB; and in a workspace the editor does not trust, `jlens lsp --untrusted` reads
  nothing outside the workspace folder, symbolic links resolved. 0.40 #36: a relative `$ref`
  resolved against a subschema's `$id` written as an absolute path is refused as the absolute
  `$ref` it amounts to; the schema's own `$id` stays the base of the paths. `jlens.json` itself
  passes the untrusted check, and a path is checked by its names before the file system is
  asked about it. 0.40 #61: there, the server resolves the links itself, one name at a time, and
  looks at none outside the folder, where `canonicalize` followed them all first. A link that
  leads out is not followed, whether a file is at its end or not: a `$ref` through one leaves its
  place unknown, where it failed the whole schema when the file was there, and `jlens.json` or a
  `schema` through one is an error in both cases.) A variable's schema, written in
  `jlens.json`, refers to files from that folder. `SchemaLoader::load_asking`, in
  `jlens-schema`, is the loop behind it: load, ask a function for the documents the report
  names, load again with those it gave, until none is new; each URI is asked for once and no
  more than 256, so that links between folders cannot make it endless. (0.40 #61: it no longer
  loads again. It looks at the schemas a load would read, without reading them, asks for the
  documents their `$ref`s miss, and goes on from those `$ref`s with each answer; the schema is
  read once, at the end. The same documents are asked for, and a load that asked for 120 of
  them beside a schema of 2.3 MB took 21 s, and takes 0.3 s. A chain of documents more than 64
  deep, which failed as nested too deep, loads: ADR 0024.)
- **What is not followed is a warning, not a failure**: a line on standard error for each
  document not found, with the number of `$ref`s to it, and one for each `$ref` to a place
  its document does not have; a message in the language server, once for each service it
  makes. `--deny-warnings` does not count them: they are about the schema, not the
  expression checked. A file that is there and is not JSON fails, as the schema's does.
- **The size.** The Windows library is 3,637,760 bytes, 16.4% over 0.32.0, against 12.2%
  after 0.33 #7: the recursive schemas (#8), the loader with its URI resolver (#9) and the
  two exports of this item. Roadmap 0.33 #12 measures the library and the JAR as released.
