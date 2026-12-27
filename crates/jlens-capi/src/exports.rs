//! The C ABI. The only module where `unsafe_code` is allowed, for `#[unsafe(no_mangle)]`: each
//! export is written by `export!`, whose body is one guarded call to a safe function, so no
//! `unsafe` block fits here. Calling these from Rust is safe; they are public so that the tests
//! go through them.

macro_rules! export {
    ($($(#[$meta:meta])* $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $target:path, $fallback:path;)*) => {
        $(
            $(#[$meta])*
            #[unsafe(no_mangle)]
            pub extern "C" fn $name($($arg: $ty),*) -> $ret {
                crate::guarded($fallback, || $target($($arg),*))
            }
        )*
    };
}

export! {
    /// The version of the library, as a number: its major number from bit 32 up, its minor one in
    /// the 16 bits below and its patch in the last 16. A host asks for it before anything else,
    /// as one made for another version calls the exports as they were there.
    jlens_version() -> u64 = crate::version, crate::zero;
    /// Creates a buffer of `len` zero bytes: its handle, or 0 when it cannot be allocated.
    jlens_buffer_new(len: usize) -> u64 = crate::buffers::create, crate::zero;
    /// The address of a buffer's bytes, valid until the buffer is freed (0 for an unknown
    /// handle).
    jlens_buffer_address(buffer: u64) -> usize = crate::buffers::address, crate::zero;
    /// The length of a buffer (0 for an unknown handle).
    jlens_buffer_len(buffer: u64) -> usize = crate::buffers::len, crate::zero;
    /// Frees a buffer: 1 when it was live, 0 for an unknown or freed handle.
    jlens_buffer_free(buffer: u64) -> u32 = crate::buffers::free, crate::zero;
    /// Compiles the UTF-8 expression in buffer `source`: a reply with the expression's handle
    /// or the error.
    jlens_compile(source: u64) -> u64 = crate::api::compile, crate::api::panicked;
    /// Frees an expression: 1 when it was live, 0 for an unknown or freed handle.
    jlens_expression_free(expression: u64) -> u32 = crate::api::expression_free, crate::zero;
    /// What an expression reads, evaluated with bindings `bindings` (0 for none): a reply with
    /// its reads as JSON text, or the error.
    jlens_reads(expression: u64, bindings: u64) -> u64 = crate::api::reads, crate::api::panicked;
    /// The built-in functions an expression names: a reply with a JSON array of their names,
    /// or the error.
    jlens_builtins(expression: u64) -> u64 = crate::api::builtins, crate::api::panicked;
    /// The union of the reads in buffer `reads`, a JSON array: a reply with the union as JSON
    /// text, or the error.
    jlens_union_reads(reads: u64) -> u64 = crate::api::union_reads, crate::api::panicked;
    /// The union of the reads of one value in buffer `reads`, a JSON array of `Read`s: a reply
    /// with the union as JSON text (`{}` for none), or the error.
    jlens_union_read(reads: u64) -> u64 = crate::api::union_read, crate::api::panicked;
    /// Makes options from the JSON text in buffer `options`: a reply with their handle or the
    /// error.
    jlens_options_new(options: u64) -> u64 = crate::api::options_new, crate::api::panicked;
    /// Frees options: 1 when they were live, 0 for an unknown or freed handle.
    jlens_options_free(options: u64) -> u32 = crate::api::options_free, crate::zero;
    /// Parses the JSON text in buffer `text` into a document, keeping the fields of the read in
    /// buffer `read` (0 for all): a reply with the document's handle or the error. `flags` is 0,
    /// or 1 for a document read without the object members whose value is `null`, at any depth,
    /// as if its text did not write them; another flag is refused (`U2005`).
    jlens_document_new(text: u64, read: u64, flags: u32) -> u64 = crate::api::document_new, crate::api::panicked;
    /// Parses as `jlens_document_new` does, taking the bytes of buffer `text` instead of a
    /// copy: the call frees that buffer, whatever it replies.
    jlens_document_take(text: u64, read: u64, flags: u32) -> u64 = crate::api::document_take, crate::api::panicked;
    /// Parses as `jlens_document_new` does the JSON text in the first `text_len` bytes of buffer
    /// `scratch`, copied out of it, with the read in the `read_len` bytes after it (0 for all the
    /// fields): a reply with the document's handle or the error, in `scratch` when it fits.
    jlens_document_in(scratch: u64, text_len: usize, read_len: usize, flags: u32) -> u64 = crate::api::document_in, crate::api::panicked;
    /// Frees a document: 1 when it was live, 0 for an unknown or freed handle.
    jlens_document_free(document: u64) -> u32 = crate::api::document_free, crate::zero;
    /// Frees a document that the host dropped without freeing, and counts it
    /// (`jlens_documents_dropped`): 1 when it was live, 0 for an unknown or freed handle.
    jlens_document_dropped(document: u64) -> u32 = crate::api::document_dropped, crate::zero;
    /// A reply with the bytes a document holds in native memory, as a JSON number: its text, and
    /// its conversion on each thread that keeps one, the calling thread included, which converts
    /// it if it has not; or the error of an unknown or freed handle (`U2002`), or of that
    /// conversion past the documents' memory limit (`U1001`).
    jlens_document_memory(document: u64) -> u64 = crate::api::document_memory, crate::api::panicked;
    /// Sets the limit of the native memory the documents hold, in bytes (0 for none): their texts
    /// and each thread's conversion, counted before they allocate. A document or a conversion
    /// that would pass it has the threads drop conversions that no evaluation uses, and fails
    /// with `U1001` and the token `documents` when that makes no room for it. Replies 1.
    jlens_documents_limit(limit: u64) -> u32 = crate::documents::set_limit, crate::zero;
    /// The bytes the documents hold against their limit now: their texts and their conversions.
    jlens_documents_held() -> u64 = crate::documents::held, crate::zero;
    /// The documents that `jlens_document_dropped` freed so far.
    jlens_documents_dropped() -> u64 = crate::documents::dropped, crate::zero;
    /// The native memory the library's allocator holds now, in bytes.
    jlens_native_memory() -> u64 = crate::allocator::current, crate::zero;
    /// The most native memory the library's allocator has held since it was loaded, in bytes.
    jlens_native_memory_peak() -> u64 = crate::allocator::peak, crate::zero;
    /// Makes bindings of the host functions in buffer `functions` (JSON text, 0 for none), run
    /// by `function` given `context`, and of the variables in buffer `variables` (values, 0 for
    /// none), as the `host` module describes: a reply with their handle or the error.
    jlens_bindings_new(functions: u64, variables: u64, function: Option<crate::host::Function>, context: u64) -> u64 = crate::host::bindings_new, crate::api::panicked;
    /// Frees bindings: 1 when they were live, 0 for an unknown or freed handle.
    jlens_bindings_free(bindings: u64) -> u32 = crate::host::bindings_free, crate::zero;
    /// Calls argument `index`, a function, of the host function's call `frame`, with the
    /// arguments in the first `arguments` bytes of that call's area (values, 0 for none): a
    /// reply with the result as values, or the error, at the start of the area, its length in
    /// the high 32 bits and the low 32 bits 0; by handle when there is no such call.
    jlens_call(frame: u64, index: u32, arguments: u64) -> u64 = crate::host::call, crate::api::panicked;
    /// The address of the area of the host function's call `frame`, made at least `len` bytes
    /// first, its bytes kept: 0 when no such call runs on this thread, or it cannot be made.
    jlens_area(frame: u64, len: usize) -> usize = crate::host::area, crate::zero;
    /// Evaluates an expression against the JSON text in the first `input_len` bytes of buffer
    /// `input` (0 for no input), with bindings `bindings` (0 for none) and options `options` (0
    /// for the defaults): a reply with the result, as JSON text (`result` 0) or values (`result`
    /// 1), or the error, in buffer `scratch` when it fits (0 for none; see the crate's Replies);
    /// `input` may be `scratch`.
    jlens_evaluate(expression: u64, input: u64, input_len: usize, bindings: u64, options: u64, result: u32, scratch: u64) -> u64 = crate::api::evaluate_into, crate::api::panicked;
    /// Evaluates an expression against a document, with bindings `bindings` (0 for none) and
    /// options `options` (0 for the defaults): a reply with the result, as JSON text (`result`
    /// 0) or values (`result` 1), or the error, in buffer `scratch` when it fits.
    jlens_evaluate_document(expression: u64, document: u64, bindings: u64, options: u64, result: u32, scratch: u64) -> u64 = crate::api::evaluate_document_into, crate::api::panicked;
    /// Evaluates an expression against a document (0 for no input), with the documents that
    /// buffer `documents` lists bound to variables (0 for none; the `documents` module gives its
    /// form), bindings `bindings` (0 for none) and options `options` (0 for the defaults): a
    /// reply with the result, as JSON text (`result` 0) or values (`result` 1), or the error, in
    /// buffer `scratch` when it fits; `documents` may be `scratch`.
    jlens_evaluate_document_with(expression: u64, document: u64, documents: u64, bindings: u64, options: u64, result: u32, scratch: u64) -> u64 = crate::api::evaluate_document_with, crate::api::panicked;
    /// Evaluates an expression against the host's own values: buffer `input` holds the input
    /// as a level, and `reader`, given `context`, writes the levels of its arrays and objects
    /// (the `source` module). With bindings `bindings` (0 for none) and options `options` (0
    /// for the defaults): a reply with the result, as JSON text (`result` 0) or values
    /// (`result` 1), or the error, in buffer `scratch` when it fits; `input` and the levels may
    /// be `scratch`.
    jlens_evaluate_source(expression: u64, input: u64, reader: Option<crate::source::Reader>, context: u64, bindings: u64, options: u64, result: u32, scratch: u64) -> u64 = crate::api::evaluate_source_into, crate::api::panicked;
    /// Evaluates an expression against the values in buffer `input` (0 for no input), with
    /// bindings `bindings` (0 for none), options `options` (0 for the defaults) and the audit
    /// options in buffer `audit`, JSON text (0 for the defaults), recording how the result was
    /// reached: a reply with the result, its error, the audit tree and its explanation as values
    /// (the `audit` module), or the error of an argument.
    jlens_evaluate_audited(expression: u64, input: u64, bindings: u64, options: u64, audit: u64) -> u64 = crate::audit::evaluate_audited, crate::api::panicked;
    /// Reads the JSON Schema text in buffer `text`, with its own URI and the other documents
    /// its `$ref`s lead to as buffer `sources` gives them (JSON text, 0 for none), as the
    /// `schema` module describes: a reply with the schema's handle or the error.
    jlens_schema_new(text: u64, sources: u64) -> u64 = crate::schema::schema_new, crate::api::panicked;
    /// What the load of schema `schema` did not read, the `$ref`s it did not follow: a reply
    /// with a JSON object, `{}` when everything was read, or the error.
    jlens_schema_report(schema: u64) -> u64 = crate::schema::schema_report, crate::api::panicked;
    /// Frees a schema: 1 when it was live, 0 for an unknown or freed handle.
    jlens_schema_free(schema: u64) -> u32 = crate::schema::schema_free, crate::zero;
    /// Makes a language service of schema `schema` (0 for none) and the declarations of
    /// variables and host functions in buffer `declarations` (JSON text, 0 for none), as the
    /// `schema` module describes: a reply with the service's handle or the error.
    jlens_service_new(schema: u64, declarations: u64) -> u64 = crate::schema::service_new, crate::api::panicked;
    /// Frees a service: 1 when it was live, 0 for an unknown or freed handle.
    jlens_service_free(service: u64) -> u32 = crate::schema::service_free, crate::zero;
    /// The diagnostics of the UTF-8 expression in buffer `text`, as service `service` gives
    /// them: a reply with a JSON array, its spans in UTF-16 offsets, or the error.
    jlens_service_diagnostics(service: u64, text: u64) -> u64 = crate::schema::service_diagnostics, crate::api::panicked;
    /// What the typing knows of the result of the UTF-8 expression in buffer `text`, as
    /// service `service` gives it: a reply with a JSON object, its spans in UTF-16 offsets,
    /// or the error.
    jlens_service_result_type(service: u64, text: u64) -> u64 = crate::schema::service_result_type, crate::api::panicked;
    /// What expression `expression` uses of the schemas of service `service`: a reply with
    /// the JSON object of roadmap 0.33 #5, or the error.
    jlens_service_uses(service: u64, expression: u64) -> u64 = crate::schema::service_uses, crate::api::panicked;
    /// The fields of the schema of service `service`'s input: a reply with the JSON array of
    /// roadmap 0.37 #9, or the error.
    jlens_service_fields(service: u64) -> u64 = crate::schema::service_fields, crate::api::panicked;
    /// Expression `expression` with the fields of its input renamed by the JSON table in buffer
    /// `renames`, as service `service` gives it: a reply with the JSON object of roadmap 0.37
    /// #13, its spans in UTF-16 offsets, or the error.
    jlens_service_rename(service: u64, expression: u64, renames: u64) -> u64 = crate::schema::service_rename, crate::api::panicked;
    /// What changed between the two answers of `jlens_service_uses` in buffers `old` and
    /// `new`: a reply with the changes as JSON text, `{}` for none, or the error.
    jlens_uses_changes(old: u64, new: u64) -> u64 = crate::schema::uses_changes, crate::api::panicked;
}
