//! Functions provided by the host application (see ADR 0006).

use std::cell::Cell;
use std::fmt;
use std::sync::Arc;

use serde_json::Value as JsonValue;

use crate::error::{Error, Result};
use crate::json::drop_json;
use crate::output::Builder;
use crate::signature::Signature;
use crate::value::{Inspect, JsonBuilder, OUTER_WRAPPER, Poll, TooLarge, Value, Visits};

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
/// A function that wants its arguments in another representation, as the bindings of another
/// language do, writes them itself, with nothing between ([`HostFunction::from_call`]).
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
    /// Whether `imp` is given its arguments as JSON, and not none, to take them from the call
    /// ([`HostFunction::from_call`]). [`HostFunction::call`] converts them: a closure around the
    /// function took 65 instructions more for each call, of 1,250 to 1,830, and an `enum` of the
    /// two kinds, 8 bytes larger, 0.8% more in a recursion that calls none (0.41 #15).
    given_json: bool,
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
            given_json: true,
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
            arity: signature.params.len(),
            signature: Some(Arc::new(signature)),
            ..HostFunction::new(0, imp)
        })
    }

    /// A function without a signature, declaring `arity` parameters, that takes its arguments
    /// from the call: each is written by a [`Builder`] of the application's where the function
    /// asks for it ([`HostCall::argument_to`]), as
    /// [`Expression::evaluate_document_to`](crate::Expression::evaluate_document_to) writes a
    /// result. A `serde_json::Value` takes 72 bytes for each number, which a list of ten million
    /// paid before the function had it in its own form. An argument that is not asked for costs
    /// nothing.
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression, HostFunction, output::Builder};
    /// use serde_json::json;
    ///
    /// /// The numbers of a value, whatever holds them.
    /// struct Numbers(Vec<f64>);
    ///
    /// impl Builder for Numbers {
    ///     type Value = ();
    ///     type Array = ();
    ///     type Object = ();
    ///
    ///     fn null(&mut self) {}
    ///     fn bool(&mut self, _: bool) {}
    ///     fn number(&mut self, value: f64) {
    ///         self.0.push(value);
    ///     }
    ///     fn string(&mut self, _: &str) {}
    ///     fn array(&mut self, len: usize) {
    ///         self.0.reserve(len);
    ///     }
    ///     fn push(&mut self, _: &mut (), _: ()) {}
    ///     fn end_array(&mut self, _: ()) {}
    ///     fn object(&mut self, _: usize) {}
    ///     fn insert(&mut self, _: &mut (), _: &str, _: ()) {}
    ///     fn end_object(&mut self, _: ()) {}
    /// }
    ///
    /// // `$median(prices)`, which sorts numbers.
    /// let median = HostFunction::from_call(1, |call| {
    ///     let mut numbers = Numbers(Vec::new());
    ///     call.argument_to(0, &mut numbers)?;
    ///     numbers.0.sort_by(f64::total_cmp);
    ///     Ok(numbers.0.get(numbers.0.len() / 2).map(|n| json!(n)))
    /// });
    /// let bindings = Bindings::new().function("median", median);
    /// let expr = Expression::compile("$median(items.price)").unwrap();
    /// let order = json!({"items": [{"price": 9}, {"price": 2}, {"price": 4}]});
    /// assert_eq!(expr.evaluate(Some(&order), &bindings).unwrap(), Some(json!(4)));
    /// ```
    pub fn from_call<F>(arity: usize, imp: F) -> Self
    where
        F: Fn(&HostCall<'_>) -> Result<Option<JsonValue>> + Send + Sync + 'static,
    {
        HostFunction {
            given_json: false,
            ..HostFunction::new(arity, move |_, call| imp(call))
        }
    }

    /// [`HostFunction::from_call`] for a function with a signature, which its arguments are
    /// checked against, and completed by, as [`HostFunction::with_signature`] says.
    ///
    /// Fails with the signature's syntax error (`S0401`, `S0402`) if it is invalid.
    pub fn from_call_with_signature<F>(signature: &str, imp: F) -> Result<Self>
    where
        F: Fn(&HostCall<'_>) -> Result<Option<JsonValue>> + Send + Sync + 'static,
    {
        Ok(HostFunction {
            given_json: false,
            ..HostFunction::with_signature(signature, move |_, call| imp(call))?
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

    /// Calls the function for `caller`, the evaluator running the call, which holds its
    /// arguments. The arguments together, and the context value `input`, are limited to `limit`
    /// bytes of JSON.
    pub(crate) fn call<'a>(
        &self,
        input: &Value<'a>,
        limit: usize,
        caller: &dyn Caller,
    ) -> Result<Value<'a>> {
        let undefined = Value::Undefined;
        let input = if self.reads_input {
            context(input)
        } else {
            &undefined
        };
        let call = HostCall {
            input,
            limit,
            budget: Cell::new(limit),
            visits: Cell::new(Visits::PER_STEP),
            too_large: Cell::new(None),
            caller,
        };
        let json = if self.given_json {
            call.json()
        } else {
            Ok(JsonArguments(Vec::new()))
        };
        let result = json.and_then(|json| (self.imp)(&json.0, &call));
        let result = result.and_then(|result| {
            result.map_or(Ok(Value::Undefined), |json| {
                let value = Value::given(&json);
                drop_json(json);
                value
            })
        });
        if let Some(e) = call.too_large.take() {
            return Err(arguments_too_large(e, limit));
        }
        // Reading an argument or the context may have failed at a level of its source.
        caller.read_failure()?;
        result
    }
}

/// The error of arguments, or of a context value, past `limit`.
fn arguments_too_large(e: TooLarge, limit: usize) -> Error {
    e.error(|| {
        format!("The arguments of a host function would exceed the size limit of {limit} bytes")
    })
}

/// The arguments of a call as JSON. They nest up to 1,000 levels, which `serde_json`'s recursive
/// drop overflows a small stack with (0.39 #40).
struct JsonArguments(Vec<Option<JsonValue>>);

impl Drop for JsonArguments {
    fn drop(&mut self) {
        while let Some(argument) = self.0.pop() {
            if let Some(json) = argument {
                drop_json(json);
            }
        }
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
    /// Gives the arguments to `read`, then fails as [`Caller::read_failure`] does.
    fn arguments(&self, read: &mut dyn FnMut(&[Value<'_>])) -> Result<()>;
    /// The arity of argument `index`, when it is a function.
    fn arity(&self, index: usize) -> Option<usize>;
    /// Applies argument `index`, a function, to `args`, and gives its result to `finish`, with
    /// the limit on its size and the evaluation's poll.
    fn apply(
        &self,
        index: usize,
        args: &[Option<JsonValue>],
        finish: &mut dyn FnMut(&Value<'_>, usize, &dyn Poll) -> Result<()>,
    ) -> Result<()>;
}

/// The context of a call to a [`HostFunction`].
pub struct HostCall<'a> {
    input: &'a dyn Inspect,
    limit: usize,
    /// What the arguments written so far leave of `limit`, which they share.
    budget: Cell<usize>,
    /// The visits left before the next poll, which they share too.
    visits: Cell<u32>,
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
        crate::stack::grow_natively(|| self.convert_input())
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

    /// The number of arguments, as the function receives them: those the call gave, and one at
    /// least for each parameter of the signature.
    pub fn arguments(&self) -> usize {
        let mut count = 0;
        // Counting them reads none.
        let _ = self.caller.arguments(&mut |args| count = args.len());
        count
    }

    /// Writes argument `index` with `builder` (ADR 0017): `None` when it is undefined, a
    /// function, which [`HostCall::function`] gives, or past the last one. For a function made
    /// with [`HostFunction::from_call`]; one that is given its arguments as JSON has them
    /// already.
    ///
    /// The arguments written count together against the size limit of a result
    /// (`Options::max_result_size`), one written twice twice: past it, and for one nested more
    /// than 1,000 levels deep, writing stops and fails with `U1001`. It fails too where the
    /// evaluation would stop: at its timeout, its cancellation or its step limit. An argument
    /// that holds a level of the input that could not be read fails with that level's error,
    /// which also ends the evaluation when the function returns, whatever it returns.
    ///
    /// [`Builder::input`] is asked as for a result: a builder that gives the application's own
    /// objects there lets the function change them.
    pub fn argument_to<B: Builder>(
        &self,
        index: usize,
        builder: &mut B,
    ) -> Result<Option<B::Value>> {
        let mut written = None;
        // On the host function's stack, which may have little left: see `Callable::call`.
        crate::stack::grow_natively(|| {
            self.write(|args, budget, visits| {
                if let Some(value) = args.get(index) {
                    written = value.write_spending(builder, budget, visits, 0)?;
                }
                Ok(())
            })
        })?;
        Ok(written)
    }

    /// Every argument as JSON, before the function runs: a part of the input that could not be
    /// read is not given to it.
    #[inline]
    fn json(&self) -> Result<JsonArguments> {
        let mut json = JsonArguments(Vec::new());
        self.write(|args, budget, visits| {
            json.0 = Vec::with_capacity(args.len());
            for value in args {
                json.0.push(value.to_json_spending(budget, visits, 0)?);
            }
            Ok(())
        })?;
        Ok(json)
    }

    /// Has `write` write arguments within what those written before left of their limit, and of
    /// the visits before the next poll.
    #[inline]
    fn write(
        &self,
        mut write: impl FnMut(
            &[Value<'_>],
            &mut usize,
            &mut Visits<'_>,
        ) -> std::result::Result<(), TooLarge>,
    ) -> Result<()> {
        let mut written = Ok(());
        // Writing an argument reads it.
        let read = self.caller.arguments(&mut |args| {
            let mut budget = self.budget.get();
            let mut visits = Visits::going_on(self.caller, self.visits.get());
            written = write(args, &mut budget, &mut visits);
            self.budget.set(budget);
            self.visits.set(visits.left());
        });
        written.map_err(|e| arguments_too_large(e, self.limit))?;
        read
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
        let mut json = None;
        if let Err(e) = self.apply(args, &mut JsonBuilder, &mut json) {
            // What was read before a failure, as deep as a result can be (0.40 #32).
            if let Some(json) = json {
                drop_json(json);
            }
            return Err(e);
        }
        Ok(json)
    }

    /// [`Callable::call`] with its result written by `builder` (ADR 0017), as
    /// [`HostCall::argument_to`] writes an argument, with nothing between.
    pub fn call_to<B: Builder>(
        &self,
        args: &[Option<JsonValue>],
        builder: &mut B,
    ) -> Result<Option<B::Value>> {
        let mut value = None;
        self.apply(args, builder, &mut value)?;
        Ok(value)
    }

    /// Writes the result of the call to `written` with `builder`. One that could not be read
    /// whole is there too when this fails, and the caller's to drop.
    fn apply<B: Builder>(
        &self,
        args: &[Option<JsonValue>],
        builder: &mut B,
        written: &mut Option<B::Value>,
    ) -> Result<()> {
        // The host function calls back on its own stack, with whatever it left of it, where the
        // evaluator keeps 128 KiB: the walks over values look at the stack every 16 levels
        // (`value::nest`) and count on that room for the levels between. Converting a deep
        // context, argument or result with 48 KiB left overflowed the stack in a debug build
        // under Linux, about 3 KiB a level (0.40 #41).
        crate::stack::grow_natively(|| {
            self.caller
                .apply(self.index, args, &mut |value, limit, poll| {
                    let (mut budget, mut visits) = (limit, Visits::new(poll));
                    *written = value
                        .write_spending(builder, &mut budget, &mut visits, 0)
                        .map_err(|e| {
                            e.error(|| {
                                format!(
                                    "The result of a function called by a host function would exceed the size limit of {limit} bytes"
                                )
                            })
                        })?;
                    Ok(())
                })
        })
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
