package io.github.thkprado.jlens;

/**
 * How a {@link Document} is read from its JSON text ({@link Document#fromJson(byte[], Read,
 * DocumentOptions)}).
 *
 * {@snippet :
 * DocumentOptions options = DocumentOptions.DEFAULTS.withDropNullFields(true);
 * }
 *
 * @param dropNullFields whether an object's member whose value is {@code null} is left out of
 *     the document, at any depth, in a document read whole or cut, as if the text did not write
 *     it. JSONata tells {@code null} from a field that is not there ({@code null > 1} fails with
 *     {@code T2010}, where a missing field gives nothing), so an application whose documents
 *     write {@code null} for "no value" reads them so, instead of rewriting their text: {@code
 *     $exists} of such a field is {@code false}, {@code $keys} does not list it, and the
 *     document written back has not got it. A {@code null} item of an array stays, and so does
 *     a document that is {@code null}; an object left with no member stays, as {@code {}}; of a
 *     key the text repeats, the last value that is not {@code null} is kept. The document keeps
 *     its text as given, which counts in {@link Document#memorySize()} and against {@link
 *     Document#setMemoryLimit(long)}; its conversions hold nothing of what they drop
 */
public record DocumentOptions(boolean dropNullFields) {
    /** The defaults: every member of the text kept. */
    public static final DocumentOptions DEFAULTS = new DocumentOptions(false);

    /**
     * These options with another {@link #dropNullFields()}.
     *
     * @param dropNullFields whether the members whose value is {@code null} are left out
     * @return the options
     */
    public DocumentOptions withDropNullFields(boolean dropNullFields) {
        return new DocumentOptions(dropNullFields);
    }

    /** The options as the C API reads them ({@code DROP_NULL_FIELDS} in {@code documents.rs}). */
    int flags() {
        return dropNullFields ? 1 : 0;
    }
}
