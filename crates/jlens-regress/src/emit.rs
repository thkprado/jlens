//! Regex compiler back-end: transforms IR into a CompiledRegex

use crate::bytesearch::{ByteArraySet, TruncatedAsciiBitmap};
use crate::insn::{
    CompiledRegex, InlineLoopBounds, Insn, LoopBounds, MAX_CHAR_SET_LENGTH,
    MAX_INLINE_BYTE_SEQ_LENGTH, pack_char_set,
};
use crate::interrupt::Steps;
use crate::ir;
use crate::ir::Node;
#[cfg(not(feature = "utf16"))]
use crate::literal::lower_code_point_sequence;
use crate::parse::Error;
use crate::startpredicate;
use crate::types::{BracketContents, CaptureGroupID, LoopID};
#[cfg(feature = "utf16")]
use crate::unicode;
#[cfg(not(feature = "std"))]
use alloc::collections::BTreeMap;
#[cfg(not(feature = "std"))]
use alloc::{
    boxed::Box,
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::convert::TryInto;
use core::ops::Range;
#[cfg(feature = "std")]
use std::{collections::BTreeMap, rc::Rc};

/// \return the bounds of a loop with the given quantifier.
fn loop_bounds(quant: &ir::Quantifier) -> LoopBounds {
    // If the loop is unbounded, just use usize::MAX, as we cannot match more
    // characters than that.
    LoopBounds {
        min: quant.min,
        max: quant.max.unwrap_or(usize::MAX),
    }
}

/// \return an anchor instruction for a given IR anchor.
fn make_anchor(anchor_type: ir::AnchorType, multiline: bool) -> Insn {
    match anchor_type {
        ir::AnchorType::StartOfLine => Insn::StartOfLine { multiline },
        ir::AnchorType::EndOfLine => Insn::EndOfLine { multiline },
    }
}

/// Return an inline bitmap if every member of the bracket fits.
fn bracket_as_ascii(bc: &BracketContents) -> Option<TruncatedAsciiBitmap> {
    let mut result = TruncatedAsciiBitmap::default();
    // We just assume that inverted brackets contain non-ASCII characters.
    if bc.invert {
        return None;
    }
    for r in bc.cps.intervals() {
        debug_assert!(r.first <= r.last);
        let valid = TruncatedAsciiBitmap::VALID_RANGE;
        if r.first < u32::from(*valid.start()) || r.last > u32::from(*valid.end()) {
            return None;
        }
        for bit in r.first..=r.last {
            result.set(bit as u8)
        }
    }
    Some(result)
}

/// Return an instruction holding the bracket's ranges inline, if they fit.
fn bracket_as_ranges(bc: &BracketContents) -> Option<Insn> {
    // Inline ranges have no invert flag.
    if bc.invert {
        return None;
    }
    let ivs = bc.cps.intervals();
    if ivs.iter().all(|iv| iv.last <= 0x7F) {
        // All ASCII, so every bound fits in a byte.
        let ascii = |i: usize| [ivs[i].first as u8, (ivs[i].last - ivs[i].first) as u8];
        return match ivs.len() {
            1 => Some(Insn::AsciiRanges1(core::array::from_fn(ascii))),
            2 => Some(Insn::AsciiRanges2(core::array::from_fn(ascii))),
            3 => Some(Insn::AsciiRanges3(core::array::from_fn(ascii))),
            _ => None,
        };
    }
    match ivs {
        [iv] => Some(Insn::CodePointRange([iv.first, iv.last - iv.first])),
        _ => None,
    }
}

/// Type which wraps up the context needed to emit a CompiledRegex.
struct Emitter<'p, 'i> {
    // jlens-regress: the steps of the compilation, one for each node or string emitted, and for
    // each interval of a bracket looked up.
    steps: &'p Steps<'i>,

    result: CompiledRegex,

    // Number of loops seen so far.
    next_loop_id: LoopID,

    // List of group names, in order, with empties for unnamed groups.
    group_names: Vec<Box<str>>,

    // jlens-regress: where each out-of-line byte literal starts in the buffer.
    byte_literals: BTreeMap<Box<[u8]>, usize>,

    // jlens-regress: the index of each bracket stored.
    brackets: BTreeMap<Rc<BracketContents>, u32>,
}

impl Emitter<'_, '_> {
    /// Emit a ByteSet instruction.
    /// We awkwardly optimize it like so.
    fn emit_byte_set_insn(&mut self, bytes: &[u8]) {
        let insn = match bytes.len() {
            0 => Insn::JustFail,
            1 => Insn::ByteSeq1(bytes.try_into().unwrap()),
            2 => Insn::ByteSet2(ByteArraySet(bytes.try_into().unwrap())),
            3 => Insn::ByteSet3(ByteArraySet(bytes.try_into().unwrap())),
            4 => Insn::ByteSet4(ByteArraySet(bytes.try_into().unwrap())),
            _ => panic!("Byte set is too long"),
        };
        self.emit_insn(insn);
    }

    /// Emit a nonempty byte sequence instruction.
    /// Sequences longer than MAX_INLINE_BYTE_SEQ_LENGTH are stored out-of-line.
    /// Bytes are stored in forward order even in a lookbehind, so they can be compared with memcmp.
    fn emit_byte_sequence_insn(&mut self, seq: &[u8]) -> Result<(), Error> {
        debug_assert!(!seq.is_empty(), "Byte sequence should not be empty");
        if seq.len() > MAX_INLINE_BYTE_SEQ_LENGTH {
            // Out-of-line. Reuse an existing occurrence in the buffer if any.
            // jlens-regress: an occurrence of the same literal, looked up in a map: searching the
            // whole buffer for each literal took time quadratic in the literals (16,000 of 21
            // bytes took 160 ms), and a literal within another is rare.
            let buffer = &mut self.result.byte_literal_buffer;
            let start = match self.byte_literals.get(seq) {
                Some(&start) => start,
                None => {
                    let start = buffer.len();
                    buffer.extend_from_slice(seq);
                    self.byte_literals.insert(Box::from(seq), start);
                    start
                }
            };
            let end = start + seq.len();
            let range = (start.try_into(), end.try_into());
            let (Ok(start), Ok(end)) = range else {
                return Err(Error {
                    text: "Byte literals too long".to_string(),
                });
            };
            self.emit_insn(Insn::ByteSeqN((start, end)));
            return Ok(());
        }

        // Inline.
        const {
            assert!(
                MAX_INLINE_BYTE_SEQ_LENGTH == 15,
                "Need to update our emitting logic"
            );
        };
        let insn = match seq.len() {
            1 => Insn::ByteSeq1(seq.try_into().unwrap()),
            2 => Insn::ByteSeq2(seq.try_into().unwrap()),
            3 => Insn::ByteSeq3(seq.try_into().unwrap()),
            4 => Insn::ByteSeq4(seq.try_into().unwrap()),
            5 => Insn::ByteSeq5(seq.try_into().unwrap()),
            6 => Insn::ByteSeq6(seq.try_into().unwrap()),
            7 => Insn::ByteSeq7(seq.try_into().unwrap()),
            8 => Insn::ByteSeq8(seq.try_into().unwrap()),
            9 => Insn::ByteSeq9(seq.try_into().unwrap()),
            10 => Insn::ByteSeq10(seq.try_into().unwrap()),
            11 => Insn::ByteSeq11(seq.try_into().unwrap()),
            12 => Insn::ByteSeq12(seq.try_into().unwrap()),
            13 => Insn::ByteSeq13(seq.try_into().unwrap()),
            14 => Insn::ByteSeq14(seq.try_into().unwrap()),
            15 => Insn::ByteSeq15(seq.try_into().unwrap()),
            _ => panic!("Unexpected byte length"),
        };
        self.emit_insn(insn);
        Ok(())
    }

    // Emit a sequence of code points, lowering to literal bytes (UTF-8).
    // jlens-regress: `backwards` in a lookbehind, which reads the last piece first; each piece
    // reads its bytes in their order.
    #[cfg(not(feature = "utf16"))]
    fn emit_code_point_sequence(
        &mut self,
        cps: &[u32],
        icase: bool,
        backwards: bool,
    ) -> Result<(), Error> {
        let mut pieces = lower_code_point_sequence(cps, icase, self.result.flags.unicode);
        if backwards {
            pieces.reverse();
        }
        for piece in pieces {
            self.emit_node(&Node::from(piece))?;
        }
        Ok(())
    }

    // Emit a sequence of code points, in a UTF-16 friendly way.
    // jlens-regress: `backwards` in a lookbehind, which reads the last code point first.
    #[cfg(feature = "utf16")]
    fn emit_code_point_sequence(
        &mut self,
        cps: &[u32],
        icase: bool,
        backwards: bool,
    ) -> Result<(), Error> {
        let unicode = self.result.flags.unicode;
        for i in 0..cps.len() {
            let cp = cps[if backwards { cps.len() - 1 - i } else { i }];
            let chars = unicode::expand_code_point(cp, icase, unicode);
            let node = match chars.len() {
                0 => panic!("Char should always unfold to at least itself"),
                1 => Node::Char { c: chars[0] },
                2..=MAX_CHAR_SET_LENGTH => Node::CharSet(chars),
                _ => panic!("Unicode case fold exceeded maximum expansion"),
            };
            self.emit_node(&node)?;
        }
        Ok(())
    }

    /// Lower a `Node::StringSet` to a right-leaning chain of `Insn::Alt` over the
    /// alternatives.
    fn emit_string_set(
        &mut self,
        alternatives: &[Box<[u32]>],
        icase: bool,
        backwards: bool,
    ) -> Result<(), Error> {
        let Some((last, priors)) = alternatives.split_last() else {
            // Empty string sets always fail.
            self.emit_insn(Insn::JustFail);
            return Ok(());
        };
        // Instruction offsets to fix up with jumps to the string set end.
        let mut jump_fixups: Vec<u32> = Vec::new();
        // Iterate over all alternatives but the last.
        for cps in priors.iter() {
            if self.steps.count_strings(1) {
                return Self::stopped();
            }
            // Start with an alt jumping to the next string.
            let alt_idx = self.emit_insn_offset(Insn::Alt { secondary: 0 });
            self.emit_code_point_sequence(cps, icase, backwards)?;
            // On success, jump past the remaining alternatives.
            // On failure, the Alt resumes at the next alternative.
            jump_fixups.push(self.emit_insn_offset(Insn::Jump { target: 0 }));
            let next = self.next_offset(); // where the next alternative starts
            match self.get_insn(alt_idx) {
                Insn::Alt { secondary } => *secondary = next,
                _ => unreachable!("Instruction should be Alt"),
            }
        }
        // Emit the last alternative.
        // Note this naturally falls through to the end of the string set.
        self.emit_code_point_sequence(last, icase, backwards)?;
        // Fix up any "on success" jumps.
        let end = self.next_offset();
        for jump_idx in jump_fixups {
            match self.get_insn(jump_idx) {
                Insn::Jump { target } => *target = end,
                _ => unreachable!("Instruction should be Jump"),
            }
        }
        Ok(())
    }

    /// jlens-regress: the error of an emitter that stops because `steps` has, which nothing shows.
    fn stopped() -> Result<(), Error> {
        Err(Error {
            text: String::new(),
        })
    }

    /// Emit an instruction.
    /// Return the "instruction" as an index.
    fn emit_insn(&mut self, insn: Insn) {
        self.result.insns.push(insn);
    }

    /// Get an instruction at a given index.
    fn get_insn(&mut self, idx: u32) -> &mut Insn {
        &mut self.result.insns[idx as usize]
    }

    /// \return the offset of the next instruction emitted.
    fn next_offset(&self) -> u32 {
        self.result.insns.len() as u32
    }

    fn emit_insn_offset(&mut self, insn: Insn) -> u32 {
        let ret = self.next_offset();
        self.emit_insn(insn);
        ret
    }

    /// Emit the `EnterLoop` or `EnterLoopLarge` instruction for a loop,
    /// followed by a reset of the capture groups it contains.
    /// \return the offset of the loop instruction.
    fn emit_enter_loop(&mut self, quant: &ir::Quantifier, enclosed_groups: Range<u16>) -> u32 {
        let loop_id = self.next_loop_id;
        self.next_loop_id += 1;
        self.result.loops += 1;
        let greedy = quant.greedy;
        let bounds = loop_bounds(quant);
        let insn = match InlineLoopBounds::try_from(bounds) {
            Ok(bounds) => Insn::EnterLoop {
                loop_id,
                greedy,
                bounds,
                exit: 0,
            },
            Err(()) => {
                let large = &mut self.result.large_loop_bounds;
                let id = large.len().try_into().expect("Too many loop bounds");
                large.push(bounds);
                Insn::EnterLoopLarge {
                    loop_id,
                    greedy,
                    bounds: id,
                    exit: 0,
                }
            }
        };
        let loop_insn = self.emit_insn_offset(insn);
        if !enclosed_groups.is_empty() {
            self.emit_insn(Insn::ResetCaptureGroups {
                start: enclosed_groups.start,
                end: enclosed_groups.end,
            })
        }
        loop_insn
    }

    /// Emit instructions corresponding to a given node.
    fn emit_node(&mut self, node: &Node) -> Result<(), Error> {
        enum Emitter<'a> {
            Node(&'a Node),
            NodeLoopFinish {
                loop_instruction_index: u32,
            },
            NodeLookaroundAssertionFinish {
                lookaround_instruction_index: u32,
                // jlens-regress: whether the lookaround is itself in a lookbehind.
                outer_in_lookbehind: bool,
            },
            NodeAltMiddle {
                alt_instruction_index: u32,
                right_node: &'a Node,
            },
            NodeAltFinish {
                alt_instruction_index: u32,
                jump_instruction_index: u32,
                right_branch_index: u32,
            },
            EndCaptureGroup {
                group: CaptureGroupID,
            },
        }

        let mut stack = vec![Emitter::Node(node)];
        // jlens-regress: whether the node emitted is matched backwards, in a lookbehind, and the
        // lookarounds it is in.
        let mut in_lookbehind = false;
        let mut lookarounds = 0;

        while let Some(inst) = stack.pop() {
            if self.steps.count(1) {
                return Self::stopped();
            }
            match inst {
                Emitter::NodeLoopFinish {
                    loop_instruction_index,
                } => {
                    self.emit_insn(Insn::LoopAgain {
                        begin: loop_instruction_index,
                    });
                    // Fix up our loop exit.
                    let exit = self.next_offset();
                    match self.get_insn(loop_instruction_index) {
                        Insn::EnterLoop { exit: e, .. } | Insn::EnterLoopLarge { exit: e, .. } => {
                            *e = exit
                        }
                        _ => panic!("Should be an EnterLoop instruction"),
                    }
                }
                Emitter::NodeLookaroundAssertionFinish {
                    lookaround_instruction_index,
                    outer_in_lookbehind,
                } => {
                    in_lookbehind = outer_in_lookbehind;
                    lookarounds -= 1;
                    self.emit_insn(Insn::Goal);
                    // Fix up the continuation.
                    let next_insn = self.next_offset();
                    match self.get_insn(lookaround_instruction_index) {
                        Insn::Lookbehind { continuation, .. } => *continuation = next_insn,
                        Insn::Lookahead { continuation, .. } => *continuation = next_insn,
                        _ => panic!("Should be a Lookaround instruction"),
                    }
                }
                Emitter::NodeAltMiddle {
                    alt_instruction_index,
                    right_node,
                } => {
                    let jump_insn = self.emit_insn_offset(Insn::Jump { target: 0 });
                    let right_branch = self.next_offset();
                    stack.push(Emitter::NodeAltFinish {
                        alt_instruction_index,
                        jump_instruction_index: jump_insn,
                        right_branch_index: right_branch,
                    });
                    stack.push(Emitter::Node(right_node));
                }
                Emitter::NodeAltFinish {
                    alt_instruction_index,
                    jump_instruction_index,
                    right_branch_index,
                } => {
                    let exit = self.next_offset();
                    // Fix up our jump targets.
                    match self.get_insn(alt_instruction_index) {
                        Insn::Alt { secondary } => *secondary = right_branch_index,
                        _ => panic!("Should be an Alt instruction"),
                    }
                    match self.get_insn(jump_instruction_index) {
                        Insn::Jump { target } => *target = exit,
                        _ => panic!("Should be a Jump instruction"),
                    }
                }
                Emitter::EndCaptureGroup { group } => self.emit_insn(Insn::EndCaptureGroup(group)),
                Emitter::Node(node) => match node {
                    Node::Empty => {}
                    Node::Goal => self.emit_insn(Insn::Goal),
                    Node::Char { c } => self.emit_insn(Insn::CodePointRange([*c, 0])),
                    Node::Cat(children) => {
                        for nn in children.iter().rev() {
                            stack.push(Emitter::Node(nn));
                        }
                    }
                    Node::Alt(left, right) => {
                        // Alternation is followed by the primary branch and has a jump to secondary
                        // branch. After primary branch, jump to the continuation.
                        let alt_insn = self.emit_insn_offset(Insn::Alt { secondary: 0 });
                        stack.push(Emitter::NodeAltMiddle {
                            alt_instruction_index: alt_insn,
                            right_node: right,
                        });
                        stack.push(Emitter::Node(left));
                    }
                    Node::Bracket(contents) => {
                        if let Some(insn) = bracket_as_ranges(contents) {
                            self.emit_insn(insn)
                        } else if let Some(ascii_contents) = bracket_as_ascii(contents) {
                            self.emit_insn(Insn::AsciiBracket(ascii_contents))
                        } else {
                            // jlens-regress: a bracket like one stored is not stored again.
                            // Each `\p{L}` of a pattern, or each copy an unrolled loop makes,
                            // stored its hundreds of intervals.
                            self.steps.count_intervals(contents.cps.intervals().len());
                            let idx = match self.brackets.get(contents) {
                                Some(&idx) => idx,
                                None => {
                                    let Ok(idx) = self.result.brackets.len().try_into() else {
                                        return Err(Error {
                                            text: "Too many brackets".to_string(),
                                        });
                                    };
                                    self.result.brackets.push((**contents).clone());
                                    self.brackets.insert(contents.clone(), idx);
                                    idx
                                }
                            };
                            self.emit_insn(Insn::Bracket(idx))
                        }
                    }
                    Node::StringSet {
                        alternatives,
                        icase,
                    } => self.emit_string_set(alternatives, *icase, in_lookbehind)?,
                    Node::MatchAny => self.emit_insn(Insn::MatchAny),
                    Node::MatchAnyExceptLineTerminator => {
                        self.emit_insn(Insn::MatchAnyExceptLineTerminator)
                    }
                    Node::Anchor {
                        anchor_type,
                        multiline,
                    } => self.emit_insn(make_anchor(*anchor_type, *multiline)),
                    Node::Loop {
                        loopee,
                        quant,
                        enclosed_groups,
                    } => {
                        let loop_insn = self.emit_enter_loop(quant, enclosed_groups.clone());
                        stack.push(Emitter::NodeLoopFinish {
                            loop_instruction_index: loop_insn,
                        });
                        stack.push(Emitter::Node(loopee));
                    }
                    Node::Loop1CharBody { loopee, quant } => {
                        match InlineLoopBounds::try_from(loop_bounds(quant)) {
                            Ok(bounds) => {
                                let id = self.result.loop1char_ips.len();
                                self.result.loop1char_ips.push(self.next_offset());
                                self.emit_insn(Insn::Loop1CharBody {
                                    id: id.try_into().expect("Too many 1-char loops"),
                                    bounds,
                                    greedy: quant.greedy,
                                });
                            }
                            Err(()) => {
                                // Too large for a 1-char loop: emit an ordinary
                                // loop. It contains no capture groups.
                                let loop_insn = self.emit_enter_loop(quant, 0..0);
                                stack.push(Emitter::NodeLoopFinish {
                                    loop_instruction_index: loop_insn,
                                });
                            }
                        }
                        stack.push(Emitter::Node(loopee));
                    }
                    Node::CaptureGroup { id, contents, name } => {
                        let group = *id;
                        self.result.groups += 1;
                        // jlens-regress: the name goes with the group's number. A lookbehind's
                        // groups are emitted in reverse, so that pushing the names in the
                        // order emitted gave them to each other's groups.
                        let index = group as usize;
                        if self.group_names.len() <= index {
                            self.group_names.resize(index + 1, "".into());
                        }
                        self.group_names[index] = name.as_deref().unwrap_or("").into();
                        self.emit_insn(Insn::BeginCaptureGroup(group));
                        stack.push(Emitter::EndCaptureGroup { group });
                        stack.push(Emitter::Node(contents));
                    }
                    Node::LookaroundAssertion {
                        negate,
                        backwards,
                        start_group,
                        end_group,
                        contents,
                    } => {
                        let lookaround = if *backwards {
                            self.emit_insn_offset(Insn::Lookbehind {
                                negate: *negate,
                                start_group: *start_group,
                                end_group: *end_group,
                                continuation: 0,
                            })
                        } else {
                            self.emit_insn_offset(Insn::Lookahead {
                                negate: *negate,
                                start_group: *start_group,
                                end_group: *end_group,
                                continuation: 0,
                            })
                        };
                        stack.push(Emitter::NodeLookaroundAssertionFinish {
                            lookaround_instruction_index: lookaround,
                            outer_in_lookbehind: in_lookbehind,
                        });
                        in_lookbehind = *backwards;
                        lookarounds += 1;
                        let deepest = &mut self.result.lookaround_depth;
                        *deepest = lookarounds.max(*deepest);
                        stack.push(Emitter::Node(contents));
                    }
                    &Node::WordBoundary {
                        invert,
                        unicode_icase,
                    } => {
                        if unicode_icase {
                            self.emit_insn(Insn::WordBoundaryUnicodeICase { invert })
                        } else {
                            self.emit_insn(Insn::WordBoundary { invert })
                        }
                    }
                    &Node::BackRef { group, icase } => {
                        debug_assert!(group >= 1, "Group should not be zero");
                        // -1 because \1 matches the first capture group, which has index 0.
                        self.emit_insn(Insn::BackRef {
                            group: group - 1,
                            icase,
                        })
                    }

                    Node::ByteSet(bytes) => self.emit_byte_set_insn(bytes),

                    Node::CharSet(chars) => {
                        debug_assert!(chars.len() <= MAX_CHAR_SET_LENGTH);
                        if chars.is_empty() {
                            self.emit_insn(Insn::JustFail);
                        } else {
                            let mut arr = [chars[0]; MAX_CHAR_SET_LENGTH];
                            arr[..chars.len()].copy_from_slice(chars.as_slice());
                            self.emit_insn(pack_char_set(arr))
                        }
                    }

                    Node::ByteSequence(seq) => self.emit_byte_sequence_insn(seq)?,
                },
            }
        }
        Ok(())
    }
}

/// Compile the given IR to a CompiledRegex, or fail if it is too large.
pub fn emit(n: &ir::Regex) -> Result<CompiledRegex, Error> {
    emit_counting(n, &Steps::new(&mut || false))
}

/// jlens-regress: `emit`, whose result means nothing once `steps` has stopped.
pub(crate) fn emit_counting(n: &ir::Regex, steps: &Steps<'_>) -> Result<CompiledRegex, Error> {
    let mut emitter = Emitter {
        steps,
        next_loop_id: 0,
        group_names: Vec::new(),
        byte_literals: BTreeMap::new(),
        brackets: BTreeMap::new(),
        result: CompiledRegex {
            insns: Vec::new(),
            brackets: Vec::new(),
            loop1char_ips: Vec::new(),
            large_loop_bounds: Vec::new(),
            byte_literal_buffer: Vec::new(),
            loops: 0,
            groups: 0,
            lookaround_depth: 0,
            group_names: None,
            flags: n.flags,
            start_pred: startpredicate::predicate_for_re(n, steps),
            #[cfg(feature = "utf16")]
            unit_start_pred: startpredicate::unit_predicate_for_re(n),
        },
    };
    emitter.emit_node(&n.node)?;
    // Jump targets are u32.
    if emitter.result.insns.len() > u32::MAX as usize {
        return Err(Error {
            text: "Too many instructions".to_string(),
        });
    }
    let mut result = emitter.result;
    // Populate group names, unless all are empty.
    debug_assert!(
        result.group_names.is_none(),
        "Group names should not be set"
    );
    if emitter.group_names.iter().any(|s| !s.is_empty()) {
        result.group_names = Some(emitter.group_names.into());
    }
    debug_assert!(
        result
            .group_names
            .as_ref()
            .is_none_or(|names| names.len() == result.groups as usize)
    );
    Ok(result)
}
