//! Finds the values a `match` misses and the arms it never reaches, with the
//! matrix algorithm from Maranget, "Warnings for pattern matching" (2007).
//!
//! Patterns are already type-checked, so the patterns in one position all have
//! the same type. No type is passed in: the constructors in a position name
//! their declaration, which lists the others.
//!
//! Every type counts as inhabited. A match on `!` or on an enum without variants
//! still needs a `_` arm, and no arm is unreachable just because its type has no
//! values.

use std::fmt;

use crate::string_pool::StrId;
use crate::types::{Declarations, Named, Names, Payload, TypeBody, TypeDefId, VariantIndex};

/// A match that misses more than this reports only the first ones.
pub const MAX_WITNESSES: usize = 3;

/// What a pattern tests. A binding is a [`Pattern::Wildcard`]. Structs and
/// variants have one pattern per declared field, in declaration order.
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Wildcard,
    Literal(Literal),
    /// Never empty: `()` is [`Literal::Unit`].
    Tuple(Vec<Pattern>),
    Struct(TypeDefId, Vec<Pattern>),
    Variant(TypeDefId, VariantIndex, Vec<Pattern>),
    /// Matches a `Vec` of exactly this length.
    Array(Vec<Pattern>),
}

/// Literals are equal when they match the same values. For `f64` that is IEEE
/// equality, so `0.0` and `-0.0` are one literal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Literal {
    Unit,
    Bool(bool),
    I64(i64),
    F64(f64),
    Str(StrId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arm {
    pub pattern: Pattern,
    /// A guard can fail, so a guarded arm covers nothing.
    pub guarded: bool,
}

/// Position of an arm in its `match`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArmIndex(pub usize);

#[derive(Debug, Clone, PartialEq)]
pub struct MatchReport {
    /// Patterns for values that no arm covers, at most [`MAX_WITNESSES`]. The
    /// match is exhaustive when there are none.
    ///
    /// For `i64`, `f64`, `str`, and `Vec` the witness is `_`, because only a
    /// wildcard can cover the values that are left.
    pub missing: Vec<Pattern>,
    pub unreachable: Vec<ArmIndex>,
}

pub fn check_match(declarations: &Declarations, arms: &[Arm]) -> MatchReport {
    todo!()
}

impl fmt::Display for Named<'_, Pattern> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::string_pool::StringPool;
    use crate::types::{PayloadField, StructField, Type, Variant};

    /// Declares the types below. Payload types do not matter to the checker, so
    /// generic parameters are written as the types used in the tests.
    struct World {
        strings: StringPool,
        declarations: Declarations,
        /// enum Result { Ok((bool, bool)), Err(str) }
        result: TypeDefId,
        /// enum Option { Some(bool), None }
        option: TypeDefId,
        /// enum Event { Launch { id: str, crewed: bool }, Abort(str), Complete }
        event: TypeDefId,
        /// enum List { Nil, Cons(bool, List) }
        list: TypeDefId,
        /// struct Route { open: bool, risk: i64 }
        route: TypeDefId,
    }

    impl World {
        fn new() -> Self {
            let mut strings = StringPool::new();
            let mut declarations = Declarations::default();
            let mut declare = |name| declarations.declare_type(strings.intern(name), vec![]);
            let [result, option, event, list, route] =
                ["Result", "Option", "Event", "List", "Route"].map(&mut declare);

            let mut define_enum = |id, variants: Vec<(&str, Payload)>| {
                let variants = variants
                    .into_iter()
                    .map(|(name, payload)| Variant {
                        name: strings.intern(name),
                        payload,
                    })
                    .collect();
                declarations.define_type(id, TypeBody::Enum(variants));
            };
            let both = Type::Tuple(vec![Type::Bool, Type::Bool]);
            define_enum(
                result,
                vec![
                    ("Ok", Payload::Tuple(vec![both])),
                    ("Err", Payload::Tuple(vec![Type::Str])),
                ],
            );
            define_enum(
                option,
                vec![
                    ("Some", Payload::Tuple(vec![Type::Bool])),
                    ("None", Payload::Unit),
                ],
            );
            let list_type = Type::Nominal(list, vec![]);
            define_enum(
                list,
                vec![
                    ("Nil", Payload::Unit),
                    ("Cons", Payload::Tuple(vec![Type::Bool, list_type])),
                ],
            );

            let (id, crewed) = (strings.intern("id"), strings.intern("crewed"));
            let launch = Payload::Named(vec![
                PayloadField {
                    name: id,
                    ty: Type::Str,
                },
                PayloadField {
                    name: crewed,
                    ty: Type::Bool,
                },
            ]);
            let variants = [
                ("Launch", launch),
                ("Abort", Payload::Tuple(vec![Type::Str])),
                ("Complete", Payload::Unit),
            ]
            .map(|(name, payload)| Variant {
                name: strings.intern(name),
                payload,
            });
            declarations.define_type(event, TypeBody::Enum(variants.to_vec()));

            let fields =
                [("open", Type::Bool), ("risk", Type::I64)].map(|(name, ty)| StructField {
                    name: strings.intern(name),
                    ty,
                    mutable: false,
                });
            declarations.define_type(route, TypeBody::Struct(fields.to_vec()));

            World {
                strings,
                declarations,
                result,
                option,
                event,
                list,
                route,
            }
        }

        fn ok(&self, payload: Pattern) -> Pattern {
            Pattern::Variant(self.result, VariantIndex(0), vec![payload])
        }

        fn err(&self, payload: Pattern) -> Pattern {
            Pattern::Variant(self.result, VariantIndex(1), vec![payload])
        }

        fn some(&self, payload: Pattern) -> Pattern {
            Pattern::Variant(self.option, VariantIndex(0), vec![payload])
        }

        fn none(&self) -> Pattern {
            Pattern::Variant(self.option, VariantIndex(1), vec![])
        }

        fn nil(&self) -> Pattern {
            Pattern::Variant(self.list, VariantIndex(0), vec![])
        }

        fn cons(&self, head: Pattern, tail: Pattern) -> Pattern {
            Pattern::Variant(self.list, VariantIndex(1), vec![head, tail])
        }

        fn check(&self, arms: &[Arm]) -> MatchReport {
            check_match(&self.declarations, arms)
        }

        fn show(&self, pattern: &Pattern) -> String {
            Names {
                declarations: &self.declarations,
                strings: &self.strings,
            }
            .of(pattern)
            .to_string()
        }

        fn missing(&self, patterns: Vec<Pattern>) -> Vec<String> {
            let arms: Vec<Arm> = patterns.into_iter().map(arm).collect();
            let report = self.check(&arms);
            report.missing.iter().map(|p| self.show(p)).collect()
        }
    }

    const ANY: Pattern = Pattern::Wildcard;
    const TRUE: Pattern = Pattern::Literal(Literal::Bool(true));
    const FALSE: Pattern = Pattern::Literal(Literal::Bool(false));

    fn int(value: i64) -> Pattern {
        Pattern::Literal(Literal::I64(value))
    }

    fn float(value: f64) -> Pattern {
        Pattern::Literal(Literal::F64(value))
    }

    fn pair(left: Pattern, right: Pattern) -> Pattern {
        Pattern::Tuple(vec![left, right])
    }

    fn arm(pattern: Pattern) -> Arm {
        Arm {
            pattern,
            guarded: false,
        }
    }

    fn guarded(pattern: Pattern) -> Arm {
        Arm {
            pattern,
            guarded: true,
        }
    }

    fn arms_at<const N: usize>(indices: [usize; N]) -> Vec<ArmIndex> {
        indices.map(ArmIndex).to_vec()
    }

    const NOTHING: [&str; 0] = [];

    #[test]
    fn a_missing_variant_is_named() {
        let world = World::new();
        assert_eq!(world.missing(vec![world.ok(ANY)]), ["Result::Err(_)"]);
        assert_eq!(world.missing(vec![world.ok(ANY), world.err(ANY)]), NOTHING);
    }

    #[test]
    fn bool_and_unit_are_covered_by_their_literals() {
        let world = World::new();
        assert_eq!(world.missing(vec![TRUE]), ["false"]);
        assert_eq!(world.missing(vec![TRUE, FALSE]), NOTHING);
        assert_eq!(
            world.missing(vec![Pattern::Literal(Literal::Unit)]),
            NOTHING
        );
    }

    #[test]
    fn witnesses_reach_into_nested_enums_and_tuples() {
        let world = World::new();
        assert_eq!(
            world.missing(vec![
                pair(world.ok(pair(TRUE, ANY)), world.none()),
                pair(world.ok(ANY), world.some(ANY)),
                pair(world.err(ANY), world.some(TRUE)),
            ]),
            [
                "(Result::Ok((false, _)), Option::None)",
                "(Result::Err(_), Option::Some(false))",
                "(Result::Err(_), Option::None)",
            ]
        );
    }

    #[test]
    fn witnesses_name_struct_and_payload_fields() {
        let world = World::new();
        let route = |open, risk| Pattern::Struct(world.route, vec![open, risk]);
        assert_eq!(
            world.missing(vec![route(TRUE, ANY), route(FALSE, int(0))]),
            ["Route { open: false, risk: _ }"]
        );
        let launch = |id, crewed| Pattern::Variant(world.event, VariantIndex(0), vec![id, crewed]);
        let complete = Pattern::Variant(world.event, VariantIndex(2), vec![]);
        assert_eq!(
            world.missing(vec![launch(ANY, TRUE), complete]),
            ["Event::Launch { id: _, crewed: false }", "Event::Abort(_)"]
        );
    }

    #[test]
    fn unbounded_types_need_a_wildcard() {
        let mut world = World::new();
        let text = Pattern::Literal(Literal::Str(world.strings.intern("a")));
        for pattern in [int(1), float(1.0), text, Pattern::Array(vec![ANY])] {
            assert_eq!(world.missing(vec![pattern.clone()]), ["_"]);
            assert_eq!(world.missing(vec![pattern, ANY]), NOTHING);
        }
        assert_eq!(
            world.missing(vec![pair(int(1), TRUE), pair(ANY, FALSE)]),
            ["(_, true)"]
        );
    }

    #[test]
    fn array_patterns_cover_only_their_own_length() {
        let world = World::new();
        let array = Pattern::Array;
        let report = world.check(&[
            arm(array(vec![])),
            arm(array(vec![TRUE])),
            arm(array(vec![ANY])),
            arm(array(vec![FALSE])),
            arm(array(vec![ANY, ANY])),
            arm(ANY),
        ]);
        assert_eq!(report.unreachable, arms_at([3]));
        assert_eq!(report.missing, []);
    }

    #[test]
    fn literals_that_match_the_same_values_are_duplicates() {
        let world = World::new();
        let report = world.check(&[arm(float(0.0)), arm(float(-0.0)), arm(float(1.0)), arm(ANY)]);
        assert_eq!(report.unreachable, arms_at([1]));
    }

    #[test]
    fn arms_covered_by_earlier_arms_are_unreachable() {
        let world = World::new();
        let report = world.check(&[
            arm(world.some(TRUE)),
            arm(world.some(TRUE)),
            arm(world.some(FALSE)),
            arm(world.some(ANY)),
            arm(world.none()),
            arm(ANY),
        ]);
        assert_eq!(report.unreachable, arms_at([1, 3, 5]));
        assert_eq!(report.missing, []);
    }

    #[test]
    fn guarded_arms_cover_nothing() {
        let world = World::new();
        let report = world.check(&[guarded(TRUE), arm(TRUE), guarded(TRUE), guarded(FALSE)]);
        assert_eq!(report.unreachable, arms_at([2]));
        assert_eq!(report.missing, [FALSE]);
        assert_eq!(world.check(&[guarded(ANY)]).missing, [ANY]);
    }

    #[test]
    fn recursive_enums_are_unfolded_only_as_deep_as_the_patterns() {
        let world = World::new();
        assert_eq!(
            world.missing(vec![world.nil(), world.cons(ANY, world.nil())]),
            ["List::Cons(_, List::Cons(_, _))"]
        );
        assert_eq!(
            world.missing(vec![world.nil(), world.cons(ANY, ANY)]),
            NOTHING
        );
    }

    #[test]
    fn a_match_without_arms_misses_everything() {
        let world = World::new();
        assert_eq!(world.missing(vec![]), ["_"]);
        let report = world.check(&[arm(ANY)]);
        assert_eq!((report.missing, report.unreachable), (vec![], vec![]));
    }

    #[test]
    fn a_long_list_of_witnesses_is_cut_off() {
        let world = World::new();
        let complete = Pattern::Variant(world.event, VariantIndex(2), vec![]);
        let missing = world.missing(vec![pair(complete, TRUE)]);
        assert_eq!(
            missing,
            [
                "(Event::Launch { id: _, crewed: _ }, _)",
                "(Event::Abort(_), _)",
                "(Event::Complete, false)",
            ]
        );
        assert_eq!(missing.len(), MAX_WITNESSES);
        assert_eq!(
            world
                .missing(vec![pair(TRUE, pair(TRUE, pair(TRUE, TRUE)))])
                .len(),
            MAX_WITNESSES
        );
    }

    #[test]
    fn patterns_display_in_source_syntax() {
        let mut world = World::new();
        let text = Pattern::Literal(Literal::Str(world.strings.intern("say \"hi\"")));
        let cases = [
            (Pattern::Literal(Literal::Unit), "()"),
            (int(-3), "-3"),
            (float(2.0), "2.0"),
            (text, r#""say \"hi\"""#),
            (Pattern::Tuple(vec![ANY]), "(_,)"),
            (Pattern::Array(vec![TRUE, ANY]), "[true, _]"),
            (world.none(), "Option::None"),
        ];
        for (pattern, expected) in cases {
            assert_eq!(world.show(&pattern), expected);
        }
    }

    // Comparison with a brute-force check over sample values

    /// A type together with the patterns and values to try.
    ///
    /// Patterns leave out at least one value of each unbounded type, and nest
    /// less deeply than values of recursive types do. The samples therefore
    /// contain a value for every case that a pattern can tell apart.
    struct Samples {
        patterns: Vec<Pattern>,
        values: Vec<Pattern>,
        /// Whether a witness is exact. For unbounded types it is `_`, which also
        /// matches values that are covered.
        exact: bool,
    }

    fn product(parts: &[&Samples], build: &dyn Fn(Vec<Pattern>) -> Pattern) -> Samples {
        let combine = |choose: &dyn Fn(&Samples) -> Vec<Pattern>| {
            let mut rows = vec![vec![]];
            for part in parts {
                rows = rows
                    .iter()
                    .flat_map(|row: &Vec<Pattern>| {
                        choose(part).into_iter().map(|last| {
                            let mut row = row.clone();
                            row.push(last);
                            row
                        })
                    })
                    .collect();
            }
            rows.into_iter().map(build).collect::<Vec<_>>()
        };
        Samples {
            patterns: combine(&|part| part.patterns.clone()),
            values: combine(&|part| part.values.clone()),
            exact: parts.iter().all(|part| part.exact),
        }
    }

    fn one_of(options: Vec<Samples>) -> Samples {
        let mut all = Samples {
            patterns: vec![ANY],
            values: vec![],
            exact: options.iter().all(|option| option.exact),
        };
        for option in options {
            all.patterns.extend(option.patterns);
            all.values.extend(option.values);
        }
        all
    }

    fn literals(patterns: &[Literal], values: &[Literal], exact: bool) -> Samples {
        let all = |literals: &[Literal]| literals.iter().copied().map(Pattern::Literal).collect();
        one_of(vec![Samples {
            patterns: all(patterns),
            values: all(values),
            exact,
        }])
    }

    fn all_samples(world: &World) -> Vec<(&'static str, Samples)> {
        let bools = [Literal::Bool(false), Literal::Bool(true)];
        let bool = literals(&bools, &bools, true);
        let unit = literals(&[Literal::Unit], &[Literal::Unit], true);
        let int = literals(
            &[Literal::I64(1), Literal::I64(2)],
            &[Literal::I64(1), Literal::I64(2), Literal::I64(3)],
            false,
        );
        let variant = |id, index, parts: &[&Samples]| {
            product(parts, &|args| {
                Pattern::Variant(id, VariantIndex(index), args)
            })
        };
        let tuple = |parts: &[&Samples]| one_of(vec![product(parts, &Pattern::Tuple)]);
        let option_of = |payload: &Samples| {
            one_of(vec![
                variant(world.option, 0, &[payload]),
                variant(world.option, 1, &[]),
            ])
        };

        let event = one_of(vec![
            variant(world.event, 0, &[&bool, &bool]),
            variant(world.event, 1, &[&bool]),
            variant(world.event, 2, &[]),
        ]);
        let array = {
            let of_length = |length| product(&vec![&bool; length], &Pattern::Array);
            let mut array = one_of(vec![of_length(0), of_length(1)]);
            array.values.extend(of_length(2).values);
            array.exact = false;
            array
        };
        let list = {
            let nil = || variant(world.list, 0, &[]);
            let longer =
                |tail: &Samples| one_of(vec![nil(), variant(world.list, 1, &[&bool, tail])]);
            let any_tail = Samples {
                patterns: vec![ANY],
                values: longer(&nil()).values,
                exact: true,
            };
            longer(&longer(&any_tail))
        };
        let route = one_of(vec![product(&[&bool, &int], &|args| {
            Pattern::Struct(world.route, args)
        })]);

        vec![
            ("(bool, ())", tuple(&[&bool, &unit])),
            ("(bool, bool, bool)", tuple(&[&bool, &bool, &bool])),
            ("Option<(bool, bool)>", option_of(&tuple(&[&bool, &bool]))),
            (
                "(Option<bool>, Option<bool>)",
                tuple(&[&option_of(&bool), &option_of(&bool)]),
            ),
            ("(Event, bool)", tuple(&[&event, &bool])),
            ("Option<i64>", option_of(&int)),
            ("(i64, i64)", tuple(&[&int, &int])),
            ("Vec<bool>", array),
            ("List", list),
            ("Route", route),
        ]
    }

    fn matches(pattern: &Pattern, value: &Pattern) -> bool {
        let all = |patterns: &[Pattern], values: &[Pattern]| {
            patterns.len() == values.len()
                && patterns.iter().zip(values).all(|(p, v)| matches(p, v))
        };
        match (pattern, value) {
            (Pattern::Wildcard, _) => true,
            (Pattern::Literal(p), Pattern::Literal(v)) => p == v,
            (Pattern::Tuple(p), Pattern::Tuple(v))
            | (Pattern::Struct(_, p), Pattern::Struct(_, v))
            | (Pattern::Array(p), Pattern::Array(v)) => all(p, v),
            (Pattern::Variant(_, p_index, p), Pattern::Variant(_, v_index, v)) => {
                p_index == v_index && all(p, v)
            }
            _ => false,
        }
    }

    fn compare_with_brute_force(world: &World, name: &str, samples: &Samples, arms: &[Arm]) {
        let report = world.check(arms);
        let context = || format!("{name}: {arms:?} gave {report:?}");
        let covered = |arms: &[Arm], value: &Pattern| {
            arms.iter()
                .any(|arm| !arm.guarded && matches(&arm.pattern, value))
        };

        let unreachable: Vec<ArmIndex> = (0..arms.len())
            .filter(|&index| {
                samples
                    .values
                    .iter()
                    .filter(|value| matches(&arms[index].pattern, value))
                    .all(|value| covered(&arms[..index], value))
            })
            .map(ArmIndex)
            .collect();
        assert_eq!(report.unreachable, unreachable, "{}", context());

        let missed: Vec<&Pattern> = samples
            .values
            .iter()
            .filter(|value| !covered(arms, value))
            .collect();
        assert_eq!(
            report.missing.is_empty(),
            missed.is_empty(),
            "{}",
            context()
        );
        for witness in &report.missing {
            let mut witnessed = samples
                .values
                .iter()
                .filter(|value| matches(witness, value));
            let is_missed = |value: &Pattern| missed.contains(&value);
            let right = if samples.exact {
                samples.values.iter().any(|value| matches(witness, value))
                    && witnessed.all(is_missed)
            } else {
                witnessed.any(is_missed)
            };
            assert!(right, "{witness:?} in {}", context());
        }
        if report.missing.len() < MAX_WITNESSES {
            for value in missed {
                assert!(
                    report.missing.iter().any(|witness| matches(witness, value)),
                    "{value:?} has no witness in {}",
                    context()
                );
            }
        }
    }

    #[test]
    fn short_matches_agree_with_brute_force() {
        let world = World::new();
        for (name, samples) in all_samples(&world) {
            let arms: Vec<Arm> = samples
                .patterns
                .iter()
                .flat_map(|pattern| [arm(pattern.clone()), guarded(pattern.clone())])
                .collect();
            for first in &arms {
                for second in &arms {
                    let arms = [first.clone(), second.clone()];
                    compare_with_brute_force(&world, name, &samples, &arms);
                }
            }
        }
    }

    #[test]
    fn long_matches_agree_with_brute_force() {
        let world = World::new();
        // A fixed linear congruential generator keeps failures repeatable.
        let mut state: u64 = 2026;
        let mut below = |limit: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize % limit
        };
        for (name, samples) in all_samples(&world) {
            let mut exhaustive = 0;
            for _ in 0..1500 {
                let arms: Vec<Arm> = (0..3 + below(8))
                    .map(|_| Arm {
                        pattern: samples.patterns[below(samples.patterns.len())].clone(),
                        guarded: below(5) == 0,
                    })
                    .collect();
                compare_with_brute_force(&world, name, &samples, &arms);
                exhaustive += usize::from(world.check(&arms).missing.is_empty());
            }
            assert!(
                (50..1450).contains(&exhaustive),
                "{name}: {exhaustive} of 1500"
            );
        }
    }
}
