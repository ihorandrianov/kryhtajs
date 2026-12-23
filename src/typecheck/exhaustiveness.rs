//! Finds the values a `match` misses and the arms it never reaches, with the
//! matrix algorithm from Maranget, "Warnings for pattern matching" (2007).
//!
//! Patterns are already type-checked, so the patterns in one position all have
//! the same type. No type is passed in: the constructors in a position name
//! their declaration, which lists the others.
//!
//! Every type counts as inhabited, so no arm is unreachable just because its type
//! has no values. The caller handles `match x {}`, which has no pattern that
//! names the enum.

use std::fmt;

use crate::string_pool::StrId;
use crate::types::{
    Declarations, Named, Names, Payload, TypeBody, TypeDefId, Variant, VariantIndex,
};

/// A match that misses more than this reports only the first ones.
pub const MAX_WITNESSES: usize = 3;

/// How many patterns the search for one missing value may go through. A short
/// match can have more combinations than anything can look at.
const MAX_STEPS: usize = 2_000_000;

/// How many patterns of one value can be open at once. The search calls itself
/// for each.
const MAX_OPEN: usize = 200;

/// The search for missing values takes too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooComplex;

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

static WILDCARD: Pattern = Pattern::Wildcard;

/// The outermost part of a pattern, without its subpatterns.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Constructor {
    kind: ConstructorKind,
    arity: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ConstructorKind {
    Literal(Literal),
    Tuple,
    Struct(TypeDefId),
    Variant(TypeDefId, VariantIndex),
    Array,
}

pub fn check_match(declarations: &Declarations, arms: &[Arm]) -> Result<MatchReport, TooComplex> {
    let search = |rows: &[Vec<&Pattern>], query, limit| {
        let mut search = Search {
            declarations,
            steps: 0,
            open: 0,
        };
        search.uncovered(rows, &[query], limit)
    };
    let mut rows: Vec<Vec<&Pattern>> = vec![];
    let mut unreachable = vec![];
    for (index, arm) in arms.iter().enumerate() {
        if search(&rows, &arm.pattern, 1)?.is_empty() {
            unreachable.push(ArmIndex(index));
        } else if !arm.guarded {
            rows.push(vec![&arm.pattern]);
        }
    }
    Ok(MatchReport {
        missing: search(&rows, &WILDCARD, MAX_WITNESSES)?.concat(),
        unreachable,
    })
}

struct Search<'d> {
    declarations: &'d Declarations,
    steps: usize,
    open: usize,
}

impl Search<'_> {
    /// Finds values that `query` matches and no row does. Returns at most `limit`
    /// witnesses, each with one pattern per column.
    fn uncovered(
        &mut self,
        rows: &[Vec<&Pattern>],
        query: &[&Pattern],
        limit: usize,
    ) -> Result<Vec<Vec<Pattern>>, TooComplex> {
        self.steps += (rows.len() + 1) * (query.len() + 1);
        if self.steps > MAX_STEPS || self.open == MAX_OPEN {
            return Err(TooComplex);
        }
        self.open += 1;
        let found = self.uncovered_in(rows, query, limit);
        self.open -= 1;
        found
    }

    fn uncovered_in(
        &mut self,
        rows: &[Vec<&Pattern>],
        query: &[&Pattern],
        limit: usize,
    ) -> Result<Vec<Vec<Pattern>>, TooComplex> {
        debug_assert!(rows.iter().all(|row| row.len() == query.len()));
        // Columns that test nothing are skipped together, because a pattern can
        // have thousands of them.
        let untested = (0..query.len())
            .take_while(|column| {
                *query[*column] == Pattern::Wildcard
                    && rows.iter().all(|row| *row[*column] == Pattern::Wildcard)
            })
            .count();
        if untested > 0 {
            let rows: Vec<Vec<&Pattern>> =
                rows.iter().map(|row| row[untested..].to_vec()).collect();
            let found = self.uncovered(&rows, &query[untested..], limit)?;
            return Ok(found
                .into_iter()
                .map(|rest| [vec![Pattern::Wildcard; untested], rest].concat())
                .collect());
        }
        let Some((first, rest)) = query.split_first() else {
            return Ok(if rows.is_empty() {
                vec![vec![]]
            } else {
                vec![]
            });
        };
        if let Some((constructor, _)) = first.split() {
            return self.uncovered_under(constructor, rows, query, limit);
        }

        let present: Vec<Constructor> = rows
            .iter()
            .filter_map(|row| row[0].split())
            .map(|(constructor, _)| constructor)
            .collect();
        let siblings = present
            .first()
            .and_then(|constructor| constructor.siblings(self.declarations));

        // Only rows that start with a wildcard cover the other constructors.
        let mut under_others = || {
            let wildcard_rows: Vec<Vec<&Pattern>> = rows
                .iter()
                .filter(|row| *row[0] == Pattern::Wildcard)
                .map(|row| row[1..].to_vec())
                .collect();
            self.uncovered(&wildcard_rows, rest, limit)
        };
        let prepend = |first: Pattern, rest: &Vec<Pattern>| {
            let mut witness = vec![first];
            witness.extend_from_slice(rest);
            witness
        };

        let Some(siblings) = siblings else {
            return Ok(under_others()?
                .iter()
                .map(|rest| prepend(Pattern::Wildcard, rest))
                .collect());
        };
        debug_assert!(
            present
                .iter()
                .all(|constructor| siblings.contains(constructor)),
            "patterns in one position have one type"
        );
        let others = if siblings.iter().all(|sibling| present.contains(sibling)) {
            vec![]
        } else {
            let others = under_others()?;
            // Wildcard rows that cover the other constructors cover these too.
            if others.is_empty() {
                return Ok(vec![]);
            }
            others
        };

        let mut witnesses = vec![];
        for sibling in siblings {
            let room = limit - witnesses.len();
            if room == 0 {
                break;
            }
            if present.contains(&sibling) {
                witnesses.extend(self.uncovered_under(sibling, rows, query, room)?);
            } else {
                let first = sibling.apply(vec![Pattern::Wildcard; sibling.arity]);
                witnesses.extend(
                    others
                        .iter()
                        .take(room)
                        .map(|rest| prepend(first.clone(), rest)),
                );
            }
        }
        Ok(witnesses)
    }

    /// [`Search::uncovered`] for the values whose first column is built by
    /// `constructor`.
    fn uncovered_under(
        &mut self,
        constructor: Constructor,
        rows: &[Vec<&Pattern>],
        query: &[&Pattern],
        limit: usize,
    ) -> Result<Vec<Vec<Pattern>>, TooComplex> {
        let rows: Vec<Vec<&Pattern>> = rows
            .iter()
            .filter_map(|row| constructor.open(row))
            .collect();
        let Some(query) = constructor.open(query) else {
            return Ok(vec![]);
        };
        let found = self.uncovered(&rows, &query, limit)?;
        Ok(found
            .into_iter()
            .map(|mut witness| {
                let rest = witness.split_off(constructor.arity);
                let mut columns = vec![constructor.apply(witness)];
                columns.extend(rest);
                columns
            })
            .collect())
    }
}

impl Pattern {
    /// `None` for a wildcard.
    fn split(&self) -> Option<(Constructor, &[Pattern])> {
        let (kind, args): (_, &[Pattern]) = match self {
            Pattern::Wildcard => return None,
            Pattern::Literal(literal) => (ConstructorKind::Literal(*literal), &[]),
            Pattern::Tuple(items) => (ConstructorKind::Tuple, items),
            Pattern::Struct(id, fields) => (ConstructorKind::Struct(*id), fields),
            Pattern::Variant(id, index, payload) => {
                (ConstructorKind::Variant(*id, *index), payload)
            }
            Pattern::Array(items) => (ConstructorKind::Array, items),
        };
        let arity = args.len();
        Some((Constructor { kind, arity }, args))
    }
}

impl Constructor {
    fn apply(self, args: Vec<Pattern>) -> Pattern {
        debug_assert_eq!(args.len(), self.arity);
        match self.kind {
            ConstructorKind::Literal(literal) => Pattern::Literal(literal),
            ConstructorKind::Tuple => Pattern::Tuple(args),
            ConstructorKind::Struct(id) => Pattern::Struct(id, args),
            ConstructorKind::Variant(id, index) => Pattern::Variant(id, index, args),
            ConstructorKind::Array => Pattern::Array(args),
        }
    }

    /// Replaces the first pattern of `row` with its subpatterns. `None` if that
    /// pattern does not match values built by this constructor.
    fn open<'p>(self, row: &[&'p Pattern]) -> Option<Vec<&'p Pattern>> {
        let (first, rest) = row.split_first()?;
        let mut columns: Vec<&Pattern> = match first.split() {
            None => vec![&WILDCARD; self.arity],
            Some((constructor, args)) if constructor == self => args.iter().collect(),
            Some(_) => return None,
        };
        columns.extend_from_slice(rest);
        Some(columns)
    }

    /// Every constructor of this one's type, in declaration order. `None` if
    /// there are too many to list.
    fn siblings(self, declarations: &Declarations) -> Option<Vec<Constructor>> {
        match self.kind {
            ConstructorKind::Literal(Literal::Unit)
            | ConstructorKind::Tuple
            | ConstructorKind::Struct(_) => Some(vec![self]),
            ConstructorKind::Literal(Literal::Bool(_)) => Some(
                [false, true]
                    .map(|value| Constructor {
                        kind: ConstructorKind::Literal(Literal::Bool(value)),
                        arity: 0,
                    })
                    .to_vec(),
            ),
            ConstructorKind::Literal(Literal::I64(_) | Literal::F64(_) | Literal::Str(_))
            | ConstructorKind::Array => None,
            ConstructorKind::Variant(id, _) => Some(
                variants(declarations, id)
                    .iter()
                    .zip(0..)
                    .map(|(variant, index)| Constructor {
                        kind: ConstructorKind::Variant(id, VariantIndex(index)),
                        arity: variant.payload.types().len(),
                    })
                    .collect(),
            ),
        }
    }
}

fn variants(declarations: &Declarations, id: TypeDefId) -> &[Variant] {
    match declarations.type_def(id).body() {
        TypeBody::Enum(variants) => variants,
        TypeBody::Struct(_) => unreachable!("a variant pattern names an enum"),
    }
}

impl fmt::Display for Named<'_, Pattern> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.names;
        let list = |patterns: &[Pattern]| {
            let shown: Vec<String> = patterns.iter().map(|p| names.of(p).to_string()).collect();
            shown.join(", ")
        };
        let type_name = |id| names.resolve(names.declarations.type_def(id).name);
        match self.item {
            Pattern::Wildcard => f.write_str("_"),
            Pattern::Literal(Literal::Unit) => f.write_str("()"),
            Pattern::Literal(Literal::Bool(value)) => write!(f, "{value}"),
            Pattern::Literal(Literal::I64(value)) => write!(f, "{value}"),
            Pattern::Literal(Literal::F64(value)) => write!(f, "{value:?}"),
            Pattern::Literal(Literal::Str(value)) => write!(f, "{:?}", names.resolve(*value)),
            Pattern::Tuple(items) => match items.as_slice() {
                [only] => write!(f, "({},)", names.of(only)),
                items => write!(f, "({})", list(items)),
            },
            Pattern::Array(items) => write!(f, "[{}]", list(items)),
            Pattern::Struct(id, patterns) => {
                let TypeBody::Struct(fields) = names.declarations.type_def(*id).body() else {
                    unreachable!("a struct pattern names a struct");
                };
                f.write_str(type_name(*id))?;
                write_fields(f, names, fields.iter().map(|field| field.name), patterns)
            }
            Pattern::Variant(id, index, patterns) => {
                let variant = &variants(names.declarations, *id)[index.0 as usize];
                write!(f, "{}::{}", type_name(*id), names.resolve(variant.name))?;
                match &variant.payload {
                    Payload::Unit => Ok(()),
                    Payload::Tuple(_) => write!(f, "({})", list(patterns)),
                    Payload::Named(fields) => {
                        write_fields(f, names, fields.iter().map(|field| field.name), patterns)
                    }
                }
            }
        }
    }
}

fn write_fields(
    f: &mut fmt::Formatter<'_>,
    names: Names<'_>,
    fields: impl Iterator<Item = StrId>,
    patterns: &[Pattern],
) -> fmt::Result {
    let shown: Vec<String> = fields
        .zip(patterns)
        .map(|(field, pattern)| format!("{}: {}", names.resolve(field), names.of(pattern)))
        .collect();
    if shown.is_empty() {
        return f.write_str(" {}");
    }
    write!(f, " {{ {} }}", shown.join(", "))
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
            check_match(&self.declarations, arms).expect("a small match")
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
        let marker = world.strings.intern("Marker");
        let marker = world.declarations.declare_type(marker, vec![]);
        world
            .declarations
            .define_type(marker, TypeBody::Struct(vec![]));
        let text = Pattern::Literal(Literal::Str(world.strings.intern("say \"hi\"")));
        let cases = [
            (Pattern::Literal(Literal::Unit), "()"),
            (int(-3), "-3"),
            (float(2.0), "2.0"),
            (text, r#""say \"hi\"""#),
            (Pattern::Tuple(vec![ANY]), "(_,)"),
            (Pattern::Array(vec![TRUE, ANY]), "[true, _]"),
            (world.none(), "Option::None"),
            (Pattern::Struct(marker, vec![]), "Marker {}"),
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
