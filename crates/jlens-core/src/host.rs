//! Functions provided by the host application (see ADR 0006).

use std::cell::Cell;
use std::fmt;
use std::sync::Arc;

use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::json::drop_json;
use crate::signature::Signature;
use crate::value::{Inspect, OUTER_WRAPPER, Poll, TooLarge, Value, Visits};

type Implementation =
    dyn Fn(&[Option<JsonValue>], &HostCall<'_>) -> Result<Option<JsonValue>> + Send + Sync;

/// A function implemented by the host application, bound to an expression through
/// [`Bindings::function`](crate::Bindings::function) and called like a built-in.
///
/// Arguments and results cross the boundary as JSON: `None` stands for *undefined*, and a
/// function passed as an argument arrives as `None`; [`HostCall::function`] gives a handle to
/// call it (ADR 0011). An error returned by the function stops the evaluation; its position and
/// token are set to the call site when it has none.
///
/// ```
/// use jlens_core::{Bindings, Expression, HostFunction};
/// use serde_json::json;
///
/// let tax = HostFunction::with_signature("<n-n?:n>", |args, _call| {
///     let amount = args[0].as_ref().and_then(|v| v.as_f64()).unwrap_or(0.0);
///     let rate = args[1].as_ref().and_then(|v| v.as_f64()).unwrap_or(0.25);
///     Ok(Some(json!(amount * rate)))
/// })
/// .unwrap();
/// let bindings = Bindings::new().function("tax", tax);
/// // `price.$tax()` takes its amount from the context, as the `-` in the signature allows.
/// let expr = Expression::compile("$tax(200) + price.$tax()").unwrap();
/// let result = expr.evaluate(Some(&json!({"price": 8})), &bindings).unwrap();
/// assert_eq!(result, Some(json!(52)));
/// ```
#[derive(Clone)]
pub struct HostFunction {
    imp: Arc<Implementation>,
    signature: Option<Arc<Signature>>,
    arity: usize,
    /// Whether [`HostCall::input`] gives the context of the call.
    reads_input: bool,
}

impl HostFunction {
    /// A function without a signature, declaring `arity` parameters.
    ///
    /// The arity plays the part of a JavaScript function's `length`. Higher-order functions use
    /// it to decide which arguments to pass (`$map` passes the index only to functions of two
    /// parameters or more), and partial application (`$f(?, 2)`) to know how many parameters
    /// there are. Arguments are passed as given, however many the call has: index them with
    /// `get`.
    pub fn new<F>(arity: usize, imp: F) -> Self
    where
        F: Fn(&[Option<JsonValue>], &HostCall<'_>) -> Result<Option<JsonValue>>
            + Send
            + Sync
            + 'static,
    {
        HostFunction {
            imp: Arc::new(imp),
            signature: None,
            arity,
            reads_input: true,
        }
    }

    /// A function with a [signature](crate::signature) such as `<n-n?:n>`, which arguments are
    /// checked against before each call, as for built-in functions (`T0410`, `T0412`), a call
    /// through a partial application (`$f(?, 2)`) included. The function then receives at
    /// least one argument per parameter in the signature (`None` for a missing optional one),
    /// and the context value, as [`HostCall::input`] gives it, where a parameter has the `-`
    /// modifier.
    /// The arity is the number of parameters in the signature.
    ///
    /// Fails with the signature's syntax error (`S0401`, `S0402`) if it is invalid.
    pub fn with_signature<F>(signature: &str, imp: F) -> Result<Self>
    where
        F: Fn(&[Option<JsonValue>], &HostCall<'_>) -> Result<Option<JsonValue>>
            + Send
            + Sync
            + 'static,
    {
        let signature = Signature::parse(signature)?;
        Ok(HostFunction {
            imp: Arc::new(imp),
            arity: signature.params.len(),
            signature: Some(Arc::new(signature)),
            reads_input: true,
        })
    }

    /// Marks the function as not reading the context of its call: [`HostCall::input`] then
    /// gives `None`. [`Expression::reads_with`](crate::Expression::reads_with) counts a call to
    /// it as reading its arguments only, where an unmarked function reads the whole context of
    /// its call, which is the whole input at the top of an expression (ADR 0016).
    ///
    /// A parameter with the `-` modifier still takes the context value when the call leaves
    /// it out, as an argument, and the analysis counts it.
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression, HostFunction};
    /// use serde_json::json;
    ///
    /// let rate = HostFunction::new(1, |args, call| {
    ///     assert_eq!(call.input(), None);
    ///     Ok(Some(json!(if args[0] == Some(json!("BR")) { 0.2 } else { 0.1 })))
    /// })
    /// .without_input();
    /// let bindings = Bindings::new().function("rate", rate);
    /// let expr = Expression::compile("price * $rate(country)").unwrap();
    /// let reads = expr.reads_with(&bindings);
    /// assert_eq!(
    ///     serde_json::to_value(reads.input()).unwrap(),
    ///     json!({"price": true, "country": true})
    /// );
    /// let order = json!({"price": 50, "country": "BR"});
    /// assert_eq!(expr.evaluate(Some(&order), &bindings).unwrap(), Some(json!(10)));
    /// ```
    pub fn without_input(mut self) -> Self {
        self.reads_input = false;
        self
    }

    /// Whether [`HostCall::input`] gives the context of a call, unless
    /// [`without_input`](HostFunction::without_input) marked the function.
    pub fn reads_input(&self) -> bool {
        self.reads_input
    }

    /// The signature, if the function has one.
    pub fn signature(&self) -> Option<&Signature> {
        self.signature.as_deref()
    }

    /// The number of declared parameters.
    pub fn arity(&self) -> usize {
        self.arity
    }

    /// Calls the function with evaluated arguments, converting them to JSON and the result back.
    /// The arguments together, and the context value, are limited to `limit` bytes of JSON.
    /// `caller` is the evaluator running the call, holding the same arguments.
    pub(crate) fn call<'a>(
        &self,
        args: &[Value<'a>],
        input: &Value<'a>,
        limit: usize,
        caller: &dyn Caller,
    ) -> Result<Value<'a>> {
        let too_large = |e: TooLarge| {
            e.error(|| {
                format!(
                    "The arguments of a host function would exceed the size limit of {limit} bytes"
                )
            })
        };
        let mut budget = limit;
        let mut visits = Visits::new(caller);
        // The arguments and the result nest up to 1,000 levels, which `serde_json`'s recursive
        // drop overflows a small stack with (0.39 #40).
        let drop_all =
            |json: Vec<Option<JsonValue>>| json.into_iter().flatten().for_each(drop_json);
        let mut json = Vec::with_capacity(args.len());
        for arg in args {
            match arg.to_json_spending(&mut budget, &mut visits, 0) {
                Ok(arg) => json.push(arg),
                Err(e) => {
                    drop_all(json);
                    return Err(too_large(e));
                }
            }
        }
        // Converting the arguments reads them: a part of the input that could not be read is
        // not given to the function.
        if let Err(e) = caller.read_failure() {
            drop_all(json);
            return Err(e);
        }
        let undefined = Value::Undefined;
        let input = if self.reads_input {
            context(input)
        } else {
            &undefined
        };
        let call = HostCall {
            input,
            limit,
            too_large: Cell::new(None),
            caller,
        };
        let result = (self.imp)(&json, &call);
        drop_all(json);
        let result = result.map(|result| {
            result.map_or(Value::Undefined, |json| {
                let value = Value::from_json(&json);
                drop_json(json);
                value
            })
        });
        if let Some(e) = call.too_large.take() {
            return Err(too_large(e));
        }
        // Reading the context may have failed at a level of its source.
        caller.read_failure()?;
        result
    }
}

impl fmt::Debug for HostFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostFunction")
            .field(
                "signature",
                &self.signature.as_ref().map(|s| s.definition.as_str()),
            )
            .field("arity", &self.arity)
            .field("reads_input", &self.reads_input)
            .finish_non_exhaustive()
    }
}

/// The context value a host function sees, as [`HostCall::input`] and as the argument of a `-`
/// parameter: the input array itself where the evaluation wrapped it so that it counts as a
/// single context value. jsonata-js passes the wrapper (`compatibility.md`).
pub(crate) fn context<'v, 'a>(input: &'v Value<'a>) -> &'v Value<'a> {
    match input {
        Value::Array(a) if a.has(OUTER_WRAPPER) && a.len() == 1 => &a.items()[0],
        v => v,
    }
}

/// The evaluator running a host call, as the call sees it (ADR 0011). A trait object, so that
/// [`HostCall`] keeps a single lifetime. Its poll is the evaluation's, for the conversions of
/// the call's values.
pub(crate) trait Caller: Poll {
    /// Fails once a level of the input could not be read from its source.
    fn read_failure(&self) -> Result<()>;
    /// The arity of argument `index`, when it is a function.
    fn arity(&self, index: usize) -> Option<usize>;
    /// Applies argument `index`, a function, to `args`.
    fn apply(&self, index: usize, args: &[Option<JsonValue>]) -> Result<Option<JsonValue>>;
}

/// The context of a call to a [`HostFunction`].
pub struct HostCall<'a> {
    input: &'a dyn Inspect,
    limit: usize,
    /// Set when the context value was too large to convert; the call then fails with `U1001`.
    too_large: Cell<Option<TooLarge>>,
    caller: &'a dyn Caller,
}

impl HostCall<'_> {
    /// The context value of the call: the input of the function call expression, such as the
    /// current item in `items.$f()`. `None` when it is undefined, and for a function marked
    /// [`without_input`](HostFunction::without_input).
    ///
    /// The value is converted to JSON when this method is called, so a function that does not
    /// need it does not pay for converting it. A value larger than the size limit of a result
    /// (`Options::max_result_size`), or nested more than 1,000 levels deep, is `None`, and the
    /// evaluation then fails with `U1001`, whatever the function returns.
    ///
    /// It is also `None` when a level of the input could not be read from its source while it
    /// was converted; the call then fails with that level's error, whatever the function
    /// returns.
    pub fn input(&self) -> Option<JsonValue> {
        // On the host function's stack, which may have little left: see `Callable::call`.
        crate::stack::grow(|| self.convert_input())
    }

    /// [`HostCall::input`], with the stack the conversion needs.
    fn convert_input(&self) -> Option<JsonValue> {
        let json = self
            .input
            .to_json_polled(self.limit, self.caller)
            .unwrap_or_else(|e| {
                self.too_large.set(Some(e));
                None
            })?;
        // What was read before the failure is not the value: the function gets none, and the
        // call fails with the failure's error when the function returns. It is dropped without
        // recursion, as deep as a result can be (0.40 #32).
        if self.caller.read_failure().is_err() {
            crate::drop_json(json);
            return None;
        }
        Some(json)
    }

    /// A handle to call argument `index` when it is a function, such as the lambda in
    /// `$retry(function() { $fetch() }, 3)`: a lambda, a built-in function, a partial
    /// application, a chain or a host function. `None` when it is not a function. Arguments are
    /// indexed as the function receives them, after the signature has been checked.
    ///
    /// The function still receives `None` in place of the argument, as ADR 0006 decided; the
    /// handle borrows the call, so it cannot be called once the function has returned.
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression, HostFunction};
    /// use serde_json::json;
    ///
    /// // `$twice($f, $x)` gives `$f($f($x))`.
    /// let twice = HostFunction::with_signature("<fx:x>", |args, call| {
    ///     let f = call.function(0).expect("a function, as the signature requires");
    ///     let once = f.call(&[args[1].clone()])?;
    ///     f.call(&[once])
    /// })
    /// .unwrap();
    /// let bindings = Bindings::new().function("twice", twice);
    /// let expr = Expression::compile("$twice(function($n) { $n * 3 }, 2)").unwrap();
    /// assert_eq!(expr.evaluate(None, &bindings).unwrap(), Some(json!(18)));
    /// ```
    pub fn function(&self, index: usize) -> Option<Callable<'_>> {
        let arity = self.caller.arity(index)?;
        Some(Callable {
            caller: self.caller,
            index,
            arity,
        })
    }
}

/// A function passed to a [`HostFunction`], which it can call while it runs (ADR 0011). Given
/// by [`HostCall::function`].
#[derive(Clone, Copy)]
pub struct Callable<'a> {
    caller: &'a dyn Caller,
    index: usize,
    arity: usize,
}

impl Callable<'_> {
    /// The number of declared parameters, as [`HostFunction::arity`] gives for a host function.
    pub fn arity(&self) -> usize {
        self.arity
    }

    /// Applies the function to `args`, as `$map` applies its function: extra arguments are
    /// passed on, missing ones are undefined, and the context value is `null`. A lambda keeps
    /// the variables of its definition.
    ///
    /// Arguments and the result cross the boundary as JSON, as for the host function itself: a
    /// sequence comes back as an array or a single value, and a function as `None`.
    ///
    /// The call is part of the evaluation: it counts as a level of depth and checks the
    /// timeout and the cancellation token, its result is limited like the evaluation's
    /// (`Options::max_result_size`), and an audit shows its steps under the host function's
    /// call. Its errors come back with their codes; returning one ends the evaluation, as any
    /// error from the expression does.
    pub fn call(&self, args: &[Option<JsonValue>]) -> Result<Option<JsonValue>> {
        // The host function calls back on its own stack, with whatever it left of it, where the
        // evaluator keeps 128 KiB: the walks over values look at the stack every 16 levels
        // (`value::nest`) and count on that room for the levels between. Converting a deep
        // context, argument or result with 48 KiB left overflowed the stack in a debug build
        // under Linux, about 3 KiB a level (0.40 #41).
        crate::stack::grow(|| self.caller.apply(self.index, args))
    }
}

impl fmt::Debug for Callable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Callable")
            .field("index", &self.index)
            .field("arity", &self.arity)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bindings, Expression};

    /// A transform that stores a closure in an object the closure can reach, by a frame or by
    /// its input, closes a cycle through that object; the object's fields are cleared when the
    /// evaluation ends (0.32 #20, #21). The host function's `Arc` counts the values left alive
    /// that hold it.
    #[test]
    fn a_transform_leaves_no_cycle() {
        let h = HostFunction::new(0, |_, _| Ok(None));
        let imp = Arc::clone(&h.imp);
        let bindings = Bindings::new().function("h", h);
        let mut leaked = Vec::new();
        for source in [
            // A call's frame and a tuple's, holding the object and the function. Before 0.36, a
            // `$clone` the expression bound to `function($x){$x}` made these transforms change
            // the object itself; they change a copy since (0.36 #18).
            "($f := function($v, $k){ ($g := function(){$v}; \
             $v ~> | $ | {'g': $g} |; 1) }; $f({'a': 1}, $h))",
            "[{'a': 1, 'k': $h}]@$i.($g := function(){$i}; $i ~> | $ | {'g': $g} |; 1)",
            // The built-in `$clone`: a copy, which no frame made before holds.
            "$map([{'a': 1, 'k': $h}], function($v){ ($g := function(){$v}; \
             $v ~> | $ | {'g': $g} |; 1) })",
            // A closure keeps its definition's input, and the update runs on the copy: the copy
            // holds a closure that holds the copy, with no frame between (0.32 #21).
            "({'a': 1, 'k': $h} ~> | $ | {'g': function(){1}} |; 1)",
            "({'a': {'b': 1}, 'k': $h} ~> | a | {'g': function(){1}} |; 1)",
            // Through frames made by the update after the copy: a call's, a tuple's.
            "({'a': 1, 'k': $h} ~> | $ | {'g': (function($o){ [1].function(){$o} })($)} |; 1)",
            "({'a': 1, 'k': $h} ~> | $ | {'g': $@$c.[1].function(){$c}} |; 1)",
        ] {
            let expr = Expression::compile(source).unwrap();
            let held = Arc::strong_count(&imp);
            expr.evaluate(None, &bindings).unwrap();
            if Arc::strong_count(&imp) != held {
                leaked.push(source);
            }
        }
        assert!(leaked.is_empty(), "{leaked:#?}");
    }
}
