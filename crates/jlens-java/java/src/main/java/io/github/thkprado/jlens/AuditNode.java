package io.github.thkprado.jlens;

import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

/**
 * One evaluation of one node of the expression, in an {@link AuditTree}. Captured values ({@link
 * #input()}, {@link #output()}, the operands of a comparison) are Java objects, as {@link
 * Expression#evaluate(Object)} returns results, cut to the {@link CaptureLimits}; {@code null}
 * stands for both {@code null} and undefined, which {@link #outcome()} tells apart for the
 * output and a {@link Comparison} for its operands.
 *
 * <p>What the node decided, when it decided something, is a {@link Decision}:
 *
 * {@snippet :
 * String why = switch (node.decision()) {
 *     case AuditNode.Comparison c -> c.left() + " against " + c.right();
 *     case AuditNode.ShortCircuit s -> "the right side was not evaluated";
 *     case AuditNode.Conditional c -> "took " + c.branch();
 *     case AuditNode.Binding b -> "bound " + b.variable();
 *     case null -> "no decision";
 * };
 * }
 *
 * @param node the number of the syntax-tree node
 * @param kind the node's type: {@code binary}, {@code path}, {@code function}, {@code
 *     condition}...
 * @param op the operator, function or variable name, {@code null} when there is none
 * @param span where the node is in the expression's source, in UTF-16 code units
 * @param source the node's source text without its comments, the white space between its words
 *     collapsed and its line breaks written as escapes, shortened to {@link
 *     CaptureLimits#maxSource()} characters (an ellipsis marks the cut)
 * @param label the {@code @label} of the node's annotation, or {@code null}
 * @param message the {@code @message} of the node's annotation, or {@code null}
 * @param checkId the {@code @id} of the node's annotation, or {@code null}
 * @param input the context value, recorded at {@link AuditLevel#FULL} only
 * @param output the value produced
 * @param outcome how the evaluation of the node ended
 * @param error the error, when {@code outcome} is {@link Outcome#ERROR}, or {@code null}
 * @param decision what the node decided, or {@code null}
 * @param filters the predicate filters applied while evaluating the node
 * @param children the evaluations recorded inside this one, in order
 */
public record AuditNode(
        int node,
        String kind,
        String op,
        Span span,
        String source,
        String label,
        String message,
        String checkId,
        Object input,
        Object output,
        Outcome outcome,
        AuditError error,
        Decision decision,
        List<Filter> filters,
        List<AuditNode> children) {

    /** Copies the lists, unmodifiable. */
    public AuditNode {
        filters = List.copyOf(filters);
        children = List.copyOf(children);
    }

    /**
     * {@return whether the node evaluated to {@code true} ({@code TRUE}), {@code false} ({@code
     * FALSE}), or something else ({@code null})}
     */
    public Boolean passed() {
        return switch (outcome) {
            case TRUE -> Boolean.TRUE;
            case FALSE -> Boolean.FALSE;
            default -> null;
        };
    }

    /**
     * {@return whether {@code other} is an equal node, its descendants equal too} The trees are
     * walked with a stack of their own, as an audit nests as deep as the evaluation did: the
     * record's own {@code equals} recursed once per level (0.38 #7).
     *
     * @param other the object to compare with
     */
    @Override
    public boolean equals(Object other) {
        if (!(other instanceof AuditNode that)) return false;
        List<AuditNode> left = new ArrayList<>(List.of(this));
        List<AuditNode> right = new ArrayList<>(List.of(that));
        while (!left.isEmpty()) {
            AuditNode a = left.removeLast();
            AuditNode b = right.removeLast();
            if (a == b) continue;
            if (!a.sameNode(b)) return false;
            left.addAll(a.children);
            right.addAll(b.children);
        }
        return true;
    }

    /**
     * {@return the hash of the node and its descendants} Walked as {@link #equals} walks them:
     * the nodes in order, each with its number of children, which tells the tree's shape.
     */
    @Override
    public int hashCode() {
        int hash = 1;
        List<AuditNode> left = new ArrayList<>(List.of(this));
        while (!left.isEmpty()) {
            AuditNode at = left.removeLast();
            hash = 31 * hash + at.ownHash();
            left.addAll(at.children);
        }
        return hash;
    }

    /** Whether the components of {@code b} other than the children are equal, and their count. */
    private boolean sameNode(AuditNode b) {
        return node == b.node && Objects.equals(kind, b.kind) && Objects.equals(op, b.op)
                && Objects.equals(span, b.span) && Objects.equals(source, b.source)
                && Objects.equals(label, b.label) && Objects.equals(message, b.message)
                && Objects.equals(checkId, b.checkId) && Objects.equals(input, b.input)
                && Objects.equals(output, b.output) && outcome == b.outcome
                && Objects.equals(error, b.error) && Objects.equals(decision, b.decision)
                && filters.equals(b.filters) && children.size() == b.children.size();
    }

    /** The hash of the components other than the children, and their count. */
    private int ownHash() {
        return Objects.hash(node, kind, op, span, source, label, message, checkId, input, output,
                outcome, error, decision, filters, children.size());
    }

    /**
     * {@return the node without its descendants: its kind, source, outcome and number of
     * children} An audit nests as deep as the evaluation did, so the text of a whole tree could
     * be long, and building it deep.
     */
    @Override
    public String toString() {
        return "AuditNode[node=" + node + ", kind=" + kind + ", source=" + source + ", outcome="
                + outcome + ", children=" + children.size() + "]";
    }

    /** How the evaluation of a node ended. */
    public enum Outcome {
        /** It produced {@code true}. */
        TRUE,
        /** It produced {@code false}. */
        FALSE,
        /** It produced another value. */
        VALUE,
        /** It produced undefined. */
        UNDEFINED,
        /** It raised an error. */
        ERROR
    }

    /** The branch a conditional took. */
    public enum Branch {
        /** The condition held. */
        THEN,
        /** The condition did not hold, and there is an {@code else} part. */
        ELSE,
        /** The condition did not hold, and there is no {@code else} part. */
        NONE
    }

    /** What a node decided: one of four records. */
    public sealed interface Decision permits Comparison, ShortCircuit, Conditional, Binding {}

    /**
     * A comparison ({@code =}, {@code !=}, {@code <}, {@code <=}, {@code >}, {@code >=}, {@code
     * in}) and the values it compared. An operand that is {@code null} was {@code null} or
     * undefined, as a field that is not there is: {@code leftUndefined} and {@code
     * rightUndefined} tell which.
     *
     * @param left the left operand
     * @param right the right operand
     * @param leftUndefined whether the left operand was undefined
     * @param rightUndefined whether the right operand was undefined
     */
    public record Comparison(Object left, Object right, boolean leftUndefined, boolean rightUndefined)
            implements Decision {
        /**
         * A comparison whose operands that are {@code null} were undefined.
         *
         * @param left the left operand, {@code null} for undefined
         * @param right the right operand, {@code null} for undefined
         */
        public Comparison(Object left, Object right) {
            this(left, right, left == null, right == null);
        }
    }

    /** An {@code and} or {@code or} whose right side was not evaluated. */
    public record ShortCircuit() implements Decision {}

    /**
     * A conditional ({@code ? :}) and the branch it took.
     *
     * @param branch the branch taken
     */
    public record Conditional(Branch branch) implements Decision {}

    /**
     * A variable binding ({@code $name := value}).
     *
     * @param variable the variable bound, with its {@code $}
     */
    public record Binding(String variable) implements Decision {}

    /**
     * The statistics of a predicate filter ({@code items[price > 10]}).
     *
     * @param node the number of the predicate's syntax-tree node
     * @param source the predicate's source text, as {@link AuditNode#source()} gives a node's
     * @param label the {@code @label} of the predicate's annotation, or {@code null}
     * @param checkId the {@code @id} of the predicate's annotation, or {@code null}
     * @param tested the items tested
     * @param passed the items that passed
     * @param rejected a sample of the items that did not pass ({@link CaptureLimits#maxRejected()})
     */
    public record Filter(int node, String source, String label, String checkId, long tested,
            long passed, List<Object> rejected) {
        /** Copies {@code rejected}, unmodifiable; it may hold {@code null}. */
        public Filter {
            rejected = java.util.Collections.unmodifiableList(new java.util.ArrayList<>(rejected));
        }
    }
}
