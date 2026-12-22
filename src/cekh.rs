//! CEKH Machine - Control, Environment, Kontinuation, Handlers
//!
//! A CEK machine evaluates expressions by maintaining explicit state:
//! - C (Control): What we're currently evaluating
//! - E (Environment): Variable bindings
//! - K (Kontinuation): What to do with the result
//! - H (Handlers): Effect handlers (user implements semantics)
//!
//! This design makes closures trivial (capture E) and enables
//! first-class continuations for algebraic effects.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::arena::Arena;
use crate::arity::Arity;
use crate::ast::{
    AstArena, BinaryOp, Block, Expr, ExprId, Pattern, PatternId, Stmt, StmtId, UnaryOp,
};
use crate::builtins::{Method, call_native, lookup_path};
use crate::cont::{Callee, ContArena, ContId, Kont, SequenceKind};
use crate::env::{EnvArena, EnvId};
use crate::error::{FaultKind, JSError, Result};
use crate::map::{MapData, MapKey};
use crate::object::{
    ArrayData, EnumData, FunctionData, Object, ObjectKind, Property, StructData,
};
use crate::runtime::Outcome;
use crate::string_pool::{StrId, StringPool};
use crate::type_table::{
    FieldMismatch, PayloadShape, RecordId, TypeTable, VariantId, field_slots, prelude,
};
use crate::types::TypeDefId;
use crate::value::{JSValue, ObjId, float_text};
use crate::{Handler, HandlerArena};

/// Control - what we're currently evaluating
#[derive(Clone, Debug)]
pub enum Control {
    /// Evaluate an expression
    Expr(ExprId),
    /// Execute a statement
    Stmt(StmtId),
    /// We have a value, apply continuation
    Value(JSValue),
    /// Returning from function
    Returning(JSValue),
    /// Halted - execution complete
    Halted(JSValue),
    /// Suspend - user space effect found
    Suspend { effect: StrId, args: Vec<JSValue> },
}

/// The CEKH machine state
pub struct CEKH {
    /// Current control
    pub control: Control,
    /// Current environment
    pub env: EnvId,
    /// Current continuation
    pub cont: ContId,

    /// Environment arena
    pub envs: EnvArena,
    /// Continuation arena
    pub conts: ContArena,
    /// Handler arena
    pub handlers: HandlerArena,
    /// Object arena
    pub objects: Arena<Object>,
    /// String pool
    pub strings: StringPool,
    /// The structs and enums that programs have declared.
    pub types: TypeTable,

    /// Steps executed by the most recent `run` call. Valid after both Ok
    /// and Err returns so the scheduler can charge fuel on every path.
    pub steps_spent: u64,

    /// Logical heap meter; exact at GC, conservative between.
    pub heap: crate::heap::HeapMeter,
    /// Cumulative logical bytes of the entries of objects: elements, fields
    /// and payloads. The arena allocation counters do not see them.
    pub growth_bytes: u64,
}

impl CEKH {
    pub fn new() -> Self {
        let envs = EnvArena::new();
        let conts = ContArena::new();
        let handlers = HandlerArena::new();
        let env = envs.global();
        let cont = conts.halt();
        let mut strings = StringPool::new();
        let types = TypeTable::with_prelude(&mut strings);

        Self {
            control: Control::Value(JSValue::Unit),
            env,
            cont,
            envs,
            handlers,
            conts,
            objects: Arena::new(),
            strings,
            types,
            steps_spent: 0,
            heap: crate::heap::HeapMeter::new(),
            growth_bytes: 0,
        }
    }

    /// Cumulative allocations across all GC-managed arenas.
    pub fn total_allocations(&self) -> u64 {
        self.objects.allocations()
            + self.envs.allocations()
            + self.conts.allocations()
            + self.handlers.allocations()
    }

    pub fn heap_counters(&self) -> crate::heap::HeapCounters {
        crate::heap::HeapCounters {
            obj_allocs: self.objects.allocations(),
            env_allocs: self.envs.allocations(),
            cont_allocs: self.conts.allocations(),
            handler_allocs: self.handlers.allocations(),
            string_bytes: self.strings.bytes_interned(),
            growth_bytes: self.growth_bytes,
        }
    }

    pub(crate) fn name_text(&self, name: StrId) -> &str {
        let text = self.strings.get(name);
        debug_assert!(text.is_some(), "identifier names are pinned, never swept");
        text.unwrap_or("?")
    }

    fn name_fault(&self, what: &str, name: StrId) -> JSError {
        JSError::Message(format!("{what} `{}`", self.name_text(name)))
    }

    pub fn fresh_exec_setup(&mut self, ast: &AstArena) {
        // The program is a block that runs in the global scope, so its
        // bindings outlive it.
        let (env, halt) = (self.envs.global(), self.conts.halt());
        self.go_on_with_block(ast.root, 0, env, halt, ast);
    }

    pub fn run(&mut self, ast: &AstArena, allowance: u64) -> Result<Outcome> {
        self.steps_spent = 0;
        loop {
            match self.control {
                Control::Halted(val) => return Ok(Outcome::Done(val)),
                Control::Suspend {
                    effect,
                    ref mut args,
                } => {
                    return Ok(Outcome::Suspended {
                        effect,
                        args: std::mem::take(args),
                    });
                }
                _ => {
                    // Checked before stepping: allowance 0 preempts
                    // immediately, and Halted/Suspend still return above
                    // even at exactly 0 so finished work is never redone.
                    if self.steps_spent >= allowance {
                        return Ok(Outcome::Preempted);
                    }
                    if self.heap.limit.is_some() && self.heap.over_limit(&self.heap_counters()) {
                        return Ok(Outcome::MemoryPressure);
                    }
                    self.step(ast)?;
                    self.steps_spent += 1;
                }
            }
        }
    }

    pub fn step(&mut self, ast: &AstArena) -> Result<()> {
        match std::mem::replace(&mut self.control, Control::Value(JSValue::Unit)) {
            Control::Expr(expr_id) => self.step_expr(expr_id, ast),
            Control::Stmt(stmt_id) => self.step_stmt(stmt_id, ast),
            Control::Value(val) => self.apply_cont(val, ast),
            Control::Returning(val) => self.handle_return(val, ast),
            Control::Halted(val) => {
                self.control = Control::Halted(val);
                Ok(())
            }
            Control::Suspend { effect, args } => {
                self.control = Control::Suspend { effect, args };
                Ok(())
            }
        }
    }

    fn step_expr(&mut self, expr_id: ExprId, ast: &AstArena) -> Result<()> {
        let expr = ast
            .get_expr(expr_id)
            .ok_or(JSError::InternalError("Invalid expression ID"))?;

        match expr {
            Expr::Unit => {
                self.control = Control::Value(JSValue::Unit);
            }
            Expr::Bool(b) => {
                self.control = Control::Value(JSValue::Bool(b));
            }
            Expr::Int(n) => {
                self.control = Control::Value(JSValue::Int(n));
            }
            Expr::Float(f) => {
                self.control = Control::Value(JSValue::Float(f));
            }
            Expr::String(str_id) => {
                self.control = Control::Value(JSValue::String(str_id));
            }

            Expr::Identifier(name) => {
                if let Some(val) = self.envs.lookup(self.env, name) {
                    self.control = Control::Value(val);
                } else {
                    return Err(self.name_fault("unknown name", name));
                }
            }

            Expr::Path { scope, name } => {
                let value = match self.find_variant(scope, name)? {
                    Some(variant) => self.unit_variant(variant)?,
                    None if self.is_map_new(scope, name) => {
                        return Err(JSError::Message(
                            "`Map::new` is written `Map::new()`".to_string(),
                        ));
                    }
                    None => lookup_path(self.name_text(scope), self.name_text(name))
                        .ok_or_else(|| self.path_fault(scope, name))?,
                };
                self.control = Control::Value(value);
            }

            Expr::Unary { op, operand } => {
                self.control = Control::Expr(operand);
                self.cont = self.conts.alloc(Kont::UnaryK { op, k: self.cont });
            }

            Expr::Binary { op, left, right } => {
                // Short-circuit operators need special handling
                match op {
                    BinaryOp::And => {
                        self.control = Control::Expr(left);
                        self.cont = self.conts.alloc(Kont::AndK {
                            right,
                            env: self.env,
                            k: self.cont,
                        });
                    }
                    BinaryOp::Or => {
                        self.control = Control::Expr(left);
                        self.cont = self.conts.alloc(Kont::OrK {
                            right,
                            env: self.env,
                            k: self.cont,
                        });
                    }
                    _ => {
                        self.control = Control::Expr(left);
                        self.cont = self.conts.alloc(Kont::BinaryLeftK {
                            op,
                            right,
                            env: self.env,
                            k: self.cont,
                        });
                    }
                }
            }

            Expr::Member { object, property } => {
                self.control = Control::Expr(object);
                self.cont = self.conts.alloc(Kont::MemberK {
                    property,
                    k: self.cont,
                });
            }

            Expr::Index { object, index } => {
                self.control = Control::Expr(object);
                self.cont = self.conts.alloc(Kont::IndexObjK {
                    index,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::Assign { target, value } => {
                if let Some(target_expr) = ast.get_expr(target) {
                    match target_expr {
                        Expr::Identifier(name) => {
                            self.control = Control::Expr(value);
                            self.cont = self.conts.alloc(Kont::AssignVarK {
                                name,
                                env: self.env,
                                k: self.cont,
                            });
                        }
                        Expr::Member { object, property } => {
                            self.control = Control::Expr(object);
                            self.cont = self.conts.alloc(Kont::AssignMemberObjK {
                                property,
                                value,
                                env: self.env,
                                k: self.cont,
                            });
                        }
                        Expr::Index { object, index } => {
                            self.control = Control::Expr(object);
                            self.cont = self.conts.alloc(Kont::AssignIndexObjK {
                                index,
                                value,
                                env: self.env,
                                k: self.cont,
                            });
                        }
                        _ => {
                            return Err(JSError::InternalError("Invalid assignment target"));
                        }
                    }
                } else {
                    return Err(JSError::InternalError("Invalid assignment target"));
                }
            }

            Expr::If {
                test,
                consequent,
                alternate,
            } => {
                self.control = Control::Expr(test);
                self.cont = self.conts.alloc(Kont::IfK {
                    consequent,
                    alternate,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::While { test, body } => {
                self.control = Control::Expr(test);
                self.cont = self.conts.alloc(Kont::WhileK {
                    test,
                    body,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::ForIn { name, iter, body } => {
                self.control = Control::Expr(iter);
                self.cont = self.conts.alloc(Kont::ForInK {
                    name,
                    body,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::ForRange {
                name,
                start,
                end,
                body,
            } => {
                self.control = Control::Expr(start);
                self.cont = self.conts.alloc(Kont::RangeStartK {
                    name,
                    end,
                    body,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::Return(None) => {
                self.control = Control::Returning(JSValue::Unit);
            }
            Expr::Return(Some(value)) => {
                self.control = Control::Expr(value);
                self.cont = self.conts.alloc(Kont::ReturnExprK { k: self.cont });
            }

            Expr::Break => {
                let body = self.innermost_loop_body("break")?;
                self.cont = self
                    .conts
                    .get(body)
                    .and_then(Kont::outer)
                    .ok_or(JSError::InternalError("Invalid loop frame"))?;
                self.control = Control::Value(JSValue::Unit);
            }

            Expr::Continue => {
                self.cont = self.innermost_loop_body("continue")?;
                self.control = Control::Value(JSValue::Unit);
            }

            Expr::Struct {
                head,
                props_start,
                props_count,
            } => {
                let record = match ast.get_expr(head) {
                    Some(Expr::Identifier(name)) => self.find_record(None, name)?,
                    Some(Expr::Path { scope, name }) => self.find_record(Some(scope), name)?,
                    _ => return Err(JSError::InternalError("Invalid struct literal head")),
                };
                let props = ast.get_prop_list(props_start, props_count);
                // Before any field runs, so that a wrong literal has no effects.
                self.slots(record, props.iter().map(|prop| prop.key), false)?;
                match props.first() {
                    None => {
                        let value = self.new_record(record, Vec::new());
                        self.control = Control::Value(value);
                    }
                    Some(first) => {
                        self.control = Control::Expr(first.value);
                        self.cont = self.conts.alloc(Kont::StructK {
                            record,
                            done: Vec::with_capacity(props.len()),
                            props_start,
                            props_idx: 1,
                            props_count,
                            env: self.env,
                            k: self.cont,
                        });
                    }
                }
            }

            Expr::Array {
                elems_start,
                elems_count,
            } => {
                if elems_count == 0 {
                    let arr_obj = Object::array();
                    let arr_id = self.objects.alloc(arr_obj);
                    self.control = Control::Value(JSValue::Array(ObjId(arr_id.index() as u32)));
                } else {
                    self.start_sequence(SequenceKind::Array, elems_start, elems_count, ast);
                }
            }

            Expr::Tuple {
                elems_start,
                elems_count,
            } => self.start_sequence(SequenceKind::Tuple, elems_start, elems_count, ast),

            Expr::Object {
                props_start,
                props_count,
            } => {
                if props_count == 0 {
                    let obj = Object::new();
                    let obj_id = self.objects.alloc(obj);
                    self.control = Control::Value(JSValue::Object(ObjId(obj_id.index() as u32)));
                } else {
                    let props = ast.get_prop_list(props_start, props_count);
                    self.control = Control::Expr(props[0].value);
                    self.cont = self.conts.alloc(Kont::ObjectK {
                        done: Vec::new(),
                        props_start,
                        props_idx: 1,
                        props_count,
                        env: self.env,
                        k: self.cont,
                    });
                }
            }

            Expr::Call {
                callee,
                args_start,
                args_count,
            } => {
                let (env, k) = (self.env, self.cont);
                let callee_expr = ast.get_expr(callee);
                if let Some(Expr::Path { scope, name }) = callee_expr
                    && let Some(constructor) = self.constructor(scope, name)?
                {
                    return self.start_args(constructor, (args_start, args_count), env, k, ast);
                }
                let (operand, frame) = match callee_expr {
                    Some(Expr::Member { object, property }) => (
                        object,
                        Kont::ReceiverK {
                            name: property,
                            args_start,
                            args_count,
                            env,
                            k,
                        },
                    ),
                    _ => (
                        callee,
                        Kont::CalleeK {
                            args_start,
                            args_count,
                            env,
                            k,
                        },
                    ),
                };
                self.control = Control::Expr(operand);
                self.cont = self.conts.alloc(frame);
            }

            Expr::Closure {
                params_start,
                params_count,
                body,
            } => {
                let function = self.alloc_function(FunctionData {
                    params_start,
                    params_count,
                    body,
                    env: self.env,
                    name: None,
                });
                self.control = Control::Value(function);
            }

            Expr::Block(block) => {
                // Only a statement can bind a name.
                let env = if block.stmts_count == 0 {
                    self.env
                } else {
                    self.envs.extend(self.env)
                };
                self.go_on_with_block(block, 0, env, self.cont, ast);
            }

            Expr::Match {
                scrutinee,
                arms_start,
                arms_count,
            } => {
                self.control = Control::Expr(scrutinee);
                self.cont = self.conts.alloc(Kont::MatchK {
                    arms_start,
                    arms_count,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::Perform {
                effect,
                args_start,
                args_count,
            } => {
                if args_count > 0 {
                    let args = ast.get_expr_list(args_start, args_count);
                    self.control = Control::Expr(args[0]);
                    self.cont = self.conts.alloc(Kont::PerformArgsK {
                        effect,
                        args_start,
                        done: Vec::with_capacity(args_count as usize),
                        args_idx: 1,
                        args_count,
                        env: self.env,
                        k: self.cont,
                    });
                } else {
                    self.do_perform(effect, Vec::new(), ast)?;
                }
            }

            Expr::Handle {
                body,
                clauses_start,
                clauses_count,
                return_param,
                return_body,
            } => {
                self.cont = self.conts.alloc(Kont::HandlerK {
                    clauses_start,
                    clauses_count,
                    env: self.env,
                    return_body,
                    return_param,
                    k: self.cont,
                });
                self.control = Control::Expr(body);
            }

            Expr::Handler {
                clauses_start,
                clauses_count,
                return_param,
                return_body,
            } => {
                let handler = Handler::new(
                    clauses_start,
                    clauses_count,
                    return_param,
                    return_body,
                    self.env,
                );
                let handler_id = self.handlers.alloc(handler);
                self.control = Control::Value(JSValue::Handler(handler_id));
            }

            Expr::HandleWith { body, handler } => {
                self.control = Control::Expr(handler);
                self.cont = self.conts.alloc(Kont::HandleWithK {
                    body,
                    env: self.env,
                    k: self.cont,
                });
            }
        }

        Ok(())
    }

    /// Evaluates the elements of a literal that has at least one.
    fn start_sequence(
        &mut self,
        kind: SequenceKind,
        elems_start: u32,
        elems_count: u16,
        ast: &AstArena,
    ) {
        let elems = ast.get_expr_list(elems_start, elems_count);
        self.control = Control::Expr(elems[0]);
        self.cont = self.conts.alloc(Kont::SequenceK {
            kind,
            done: Vec::new(),
            elems_start,
            elems_idx: 1,
            elems_count,
            env: self.env,
            k: self.cont,
        });
    }

    fn alloc_function(&mut self, data: FunctionData) -> JSValue {
        let id = self.objects.alloc(Object::closure(data));
        JSValue::Function(ObjId(id.index() as u32))
    }

    /// Runs `block` from the statement at `stmts_idx` on. After the last
    /// statement comes the block's value, which goes straight to `k`.
    fn go_on_with_block(
        &mut self,
        block: Block,
        stmts_idx: u32,
        env: EnvId,
        k: ContId,
        ast: &AstArena,
    ) {
        self.env = env;
        let stmts = ast.get_stmt_list(block.stmts_start, block.stmts_count);
        if let Some(stmt) = stmts.get(stmts_idx as usize) {
            self.control = Control::Stmt(*stmt);
            self.cont = self.conts.alloc(Kont::BlockK {
                block,
                stmts_idx: stmts_idx + 1,
                env,
                k,
            });
        } else {
            self.control = match block.value {
                Some(value) => Control::Expr(value),
                None => Control::Value(JSValue::Unit),
            };
            self.cont = k;
        }
    }

    /// Runs the body of a `for` over `array` for the element at `next`, or
    /// ends the loop.
    fn go_on_with_array(
        &mut self,
        (name, body): (StrId, ExprId),
        array: ObjId,
        (next, length): (u64, u64),
        env: EnvId,
        k: ContId,
    ) -> Result<()> {
        if next >= length {
            self.control = Control::Value(JSValue::Unit);
            self.cont = k;
            return Ok(());
        }
        let element = self
            .objects
            .get(array.into_arena_id())
            .and_then(Object::as_array)
            .and_then(|data| data.elements.get(next as usize))
            .copied()
            .ok_or(JSError::InternalError("a loop ran past its array"))?;
        self.control = Control::Expr(body);
        self.env = self.envs.bind(env, name, element);
        self.cont = self.conts.alloc(Kont::ForInBodyK {
            name,
            body,
            array,
            next: next + 1,
            length,
            env,
            k,
        });
        Ok(())
    }

    /// Runs the body of a `for` over a range for `next`, or ends the loop.
    fn go_on_with_range(
        &mut self,
        (name, body): (StrId, ExprId),
        (next, end): (i64, i64),
        env: EnvId,
        k: ContId,
    ) {
        if next >= end {
            self.control = Control::Value(JSValue::Unit);
            self.cont = k;
            return;
        }
        self.control = Control::Expr(body);
        self.env = self.envs.bind(env, name, JSValue::Int(next));
        self.cont = self.conts.alloc(Kont::RangeBodyK {
            name,
            // `next` is below `end`, so this cannot overflow.
            next: next + 1,
            end,
            body,
            env,
            k,
        });
    }

    fn step_stmt(&mut self, stmt_id: StmtId, ast: &AstArena) -> Result<()> {
        let stmt = ast
            .get_stmt(stmt_id)
            .ok_or(JSError::InternalError("Invalid statement ID"))?;

        match stmt {
            Stmt::Expr(expr) => {
                self.control = Control::Expr(expr);
            }

            Stmt::Let { name, init } => {
                self.control = Control::Expr(init);
                self.cont = self.conts.alloc(Kont::LetK {
                    name,
                    env: self.env,
                    k: self.cont,
                });
            }

            Stmt::Fn {
                name,
                params_start,
                params_count,
                body,
            } => {
                let function = self.alloc_function(FunctionData {
                    params_start,
                    params_count,
                    body,
                    env: self.env,
                    name: Some(name),
                });
                self.envs.define(self.env, name, function);
                self.control = Control::Value(JSValue::Unit);
            }

            Stmt::Declaration => {
                self.control = Control::Value(JSValue::Unit);
            }
        }

        Ok(())
    }

    fn apply_cont(&mut self, val: JSValue, ast: &AstArena) -> Result<()> {
        // Take ownership to avoid cloning. The old continuation slot becomes Halt
        // (which is fine - we're done with it, and GC will eventually reclaim it).
        let kont = self
            .conts
            .take(self.cont)
            .ok_or(JSError::InternalError("Invalid continuation"))?;

        match kont {
            Kont::Halt => {
                self.control = Control::Halted(val);
            }

            Kont::UnaryK { op, k } => {
                let result = self.apply_unary(op, val)?;
                self.control = Control::Value(result);
                self.cont = k;
            }

            Kont::BinaryLeftK { op, right, env, k } => {
                self.control = Control::Expr(right);
                self.env = env;
                self.cont = self.conts.alloc(Kont::BinaryRightK { op, left: val, k });
            }

            Kont::BinaryRightK { op, left, k } => {
                let result = self.apply_binary(op, left, val)?;
                self.control = Control::Value(result);
                self.cont = k;
            }

            Kont::AndK { right, env, k } => {
                self.short_circuit(BinaryOp::And, val, right, env, k)?;
            }

            Kont::OrK { right, env, k } => {
                self.short_circuit(BinaryOp::Or, val, right, env, k)?;
            }

            Kont::MemberK { property, k } => {
                let result = self.get_property(val, property)?;
                self.control = Control::Value(result);
                self.cont = k;
            }

            Kont::IndexObjK { index, env, k } => {
                self.control = Control::Expr(index);
                self.env = env;
                self.cont = self.conts.alloc(Kont::IndexKeyK { obj: val, k });
            }

            Kont::IndexKeyK { obj, k } => {
                let result = self.get_index(obj, val)?;
                self.control = Control::Value(result);
                self.cont = k;
            }

            Kont::AssignVarK { name, env, k } => {
                if !self.envs.assign(env, name, val) {
                    return Err(self.name_fault("cannot assign to undeclared name", name));
                }
                self.control = Control::Value(JSValue::Unit);
                self.cont = k;
            }

            Kont::AssignMemberObjK {
                property,
                value,
                env,
                k,
            } => {
                self.control = Control::Expr(value);
                self.env = env;
                self.cont = self.conts.alloc(Kont::AssignMemberValK {
                    obj: val,
                    property,
                    k,
                });
            }

            Kont::AssignMemberValK { obj, property, k } => {
                self.set_property(obj, property, val)?;
                self.control = Control::Value(JSValue::Unit);
                self.cont = k;
            }

            Kont::AssignIndexObjK {
                index,
                value,
                env,
                k,
            } => {
                self.control = Control::Expr(index);
                self.env = env;
                self.cont = self.conts.alloc(Kont::AssignIndexKeyK {
                    obj: val,
                    value,
                    env,
                    k,
                });
            }

            Kont::AssignIndexKeyK { obj, value, env, k } => {
                self.control = Control::Expr(value);
                self.env = env;
                self.cont = self.conts.alloc(Kont::AssignIndexValK { obj, key: val, k });
            }

            Kont::AssignIndexValK { obj, key, k } => {
                self.set_index(obj, key, val)?;
                self.control = Control::Value(JSValue::Unit);
                self.cont = k;
            }

            Kont::IfK {
                consequent,
                alternate,
                env,
                k,
            } => {
                let branch = if condition(val)? {
                    Some(consequent)
                } else {
                    alternate
                };
                self.control = match branch {
                    Some(branch) => Control::Expr(branch),
                    None => Control::Value(JSValue::Unit),
                };
                self.env = env;
                self.cont = k;
            }

            Kont::WhileK { test, body, env, k } => {
                if condition(val)? {
                    self.control = Control::Expr(body);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::WhileBodyK { test, body, env, k });
                } else {
                    self.control = Control::Value(JSValue::Unit);
                    self.cont = k;
                }
            }

            Kont::WhileBodyK { test, body, env, k } => {
                self.control = Control::Expr(test);
                self.env = env;
                self.cont = self.conts.alloc(Kont::WhileK { test, body, env, k });
            }

            Kont::ForInK { name, body, env, k } => {
                let elements = match val {
                    JSValue::Array(id) => Some(id),
                    _ => None,
                }
                .and_then(|id| Some((id, self.objects.get(id.into_arena_id())?.as_array()?)));
                let Some((array, data)) = elements else {
                    return Err(JSError::Message(format!(
                        "`for` walks an array, got {}",
                        val.kind()
                    )));
                };
                let length = data.elements.len() as u64;
                self.go_on_with_array((name, body), array, (0, length), env, k)?;
            }

            Kont::ForInBodyK {
                name,
                body,
                array,
                next,
                length,
                env,
                k,
            } => self.go_on_with_array((name, body), array, (next, length), env, k)?,

            Kont::RangeStartK {
                name,
                end,
                body,
                env,
                k,
            } => {
                let start = range_bound(val)?;
                self.control = Control::Expr(end);
                self.env = env;
                self.cont = self.conts.alloc(Kont::RangeEndK {
                    name,
                    start,
                    body,
                    env,
                    k,
                });
            }

            Kont::RangeEndK {
                name,
                start,
                body,
                env,
                k,
            } => self.go_on_with_range((name, body), (start, range_bound(val)?), env, k),

            Kont::RangeBodyK {
                name,
                next,
                end,
                body,
                env,
                k,
            } => self.go_on_with_range((name, body), (next, end), env, k),

            Kont::CalleeK {
                args_start,
                args_count,
                env,
                k,
            } => self.start_args(Callee::Value(val), (args_start, args_count), env, k, ast)?,

            Kont::ReceiverK {
                name,
                args_start,
                args_count,
                env,
                k,
            } => {
                let callee = self.member_callee(val, name)?;
                self.start_args(callee, (args_start, args_count), env, k, ast)?;
            }

            Kont::ArgsK {
                callee,
                mut done,
                args_start,
                args_idx,
                args_count,
                env,
                k,
            } => {
                done.push(val);

                if args_idx >= args_count {
                    self.call(callee, done, k, ast)?;
                } else {
                    let args = ast.get_expr_list(args_start, args_count);
                    self.control = Control::Expr(args[args_idx as usize]);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ArgsK {
                        callee,
                        done,
                        args_start,
                        args_idx: args_idx + 1,
                        args_count,
                        env,
                        k,
                    });
                }
            }

            Kont::HandleWithK { body, env, k } => {
                let JSValue::Handler(handler_id) = val else {
                    return Err(JSError::syntax_error("Expected handler"));
                };

                let handler = self
                    .handlers
                    .get(handler_id)
                    .ok_or(JSError::runtime_error("Invalid handler"))?;

                self.control = Control::Expr(body);
                self.env = env;
                self.cont = self.conts.alloc(Kont::HandlerK {
                    clauses_start: handler.clauses_start,
                    clauses_count: handler.clauses_count,
                    env: handler.env,
                    return_param: handler.return_param,
                    return_body: handler.return_body,
                    k,
                });
            }

            Kont::ReturnK { env, k } => {
                self.env = env;
                self.cont = k;
                self.control = Control::Value(val);
            }

            Kont::ReturnExprK { k } => {
                self.cont = k;
                self.control = Control::Returning(val);
            }

            Kont::SequenceK {
                kind,
                mut done,
                elems_start,
                elems_idx,
                elems_count,
                env,
                k,
            } => {
                done.push(val);

                if elems_idx >= elems_count {
                    self.growth_bytes += crate::heap::PER_ENTRY * done.len() as u64;
                    self.control = Control::Value(match kind {
                        SequenceKind::Array => {
                            let mut arr_obj = Object::array();
                            if let ObjectKind::Array(ref mut data) = arr_obj.kind {
                                data.elements = done;
                            }
                            let arr_id = self.objects.alloc(arr_obj);
                            JSValue::Array(ObjId(arr_id.index() as u32))
                        }
                        SequenceKind::Tuple => {
                            let id = self.objects.alloc(Object::tuple(done));
                            JSValue::Tuple(ObjId(id.index() as u32))
                        }
                    });
                    self.cont = k;
                } else {
                    let elems = ast.get_expr_list(elems_start, elems_count);
                    self.control = Control::Expr(elems[elems_idx as usize]);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::SequenceK {
                        kind,
                        done,
                        elems_start,
                        elems_idx: elems_idx + 1,
                        elems_count,
                        env,
                        k,
                    });
                }
            }

            Kont::ObjectK {
                mut done,
                props_start,
                props_idx,
                props_count,
                env,
                k,
            } => {
                let props = ast.get_prop_list(props_start, props_count);
                let key = props[props_idx as usize - 1].key;
                done.push((key, val));

                if props_idx >= props_count {
                    let mut obj = Object::new();
                    for (key, value) in done {
                        obj.properties.insert(key, Property::value(value));
                    }
                    let obj_id = self.objects.alloc(obj);
                    self.control = Control::Value(JSValue::Object(ObjId(obj_id.index() as u32)));
                    self.cont = k;
                } else {
                    self.control = Control::Expr(props[props_idx as usize].value);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ObjectK {
                        done,
                        props_start,
                        props_idx: props_idx + 1,
                        props_count,
                        env,
                        k,
                    });
                }
            }

            Kont::StructK {
                record,
                mut done,
                props_start,
                props_idx,
                props_count,
                env,
                k,
            } => {
                done.push(val);
                let props = ast.get_prop_list(props_start, props_count);
                if let Some(next) = props.get(props_idx as usize) {
                    self.control = Control::Expr(next.value);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::StructK {
                        record,
                        done,
                        props_start,
                        props_idx: props_idx + 1,
                        props_count,
                        env,
                        k,
                    });
                } else {
                    let slots = self.slots(record, props.iter().map(|prop| prop.key), false)?;
                    let mut fields = vec![JSValue::Unit; slots.len()];
                    for (slot, value) in slots.into_iter().zip(done) {
                        fields[slot] = value;
                    }
                    let value = self.new_record(record, fields);
                    self.control = Control::Value(value);
                    self.cont = k;
                }
            }

            Kont::LetK { name, env, k } => {
                self.envs.define(env, name, val);
                self.control = Control::Value(JSValue::Unit);
                self.cont = k;
            }

            Kont::BlockK {
                block,
                stmts_idx,
                env,
                k,
            } => self.go_on_with_block(block, stmts_idx, env, k, ast),

            Kont::MatchK {
                arms_start,
                arms_count,
                env,
                k,
            } => {
                self.try_match_arms(val, arms_start, 0, arms_count, env, k, ast)?;
            }

            Kont::GuardK {
                scrutinee,
                arms_start,
                arms_idx,
                arms_count,
                match_env,
                env,
                k,
            } => {
                if condition(val)? {
                    let arms = ast.get_arm_list(arms_start, arms_count);
                    self.env = match_env;
                    self.control = Control::Expr(arms[arms_idx as usize].body);
                    self.cont = k;
                } else {
                    let next = arms_idx + 1;
                    self.try_match_arms(scrutinee, arms_start, next, arms_count, env, k, ast)?;
                }
            }

            Kont::HandlerK {
                return_body,
                return_param,
                env,
                k,
                ..
            } => {
                // Apply the return clause if present
                if return_body.is_some() {
                    // Bind the return parameter and evaluate return_body
                    let return_env = self.envs.bind(env, return_param, val);
                    self.control = Control::Expr(return_body);
                    self.env = return_env;
                    self.cont = k;
                } else {
                    self.control = Control::Value(val);
                    self.cont = k;
                }
            }

            Kont::PerformArgsK {
                effect,
                mut done,
                args_start,
                args_idx,
                args_count,
                env,
                k,
            } => {
                done.push(val);
                if args_idx < args_count {
                    let args = ast.get_expr_list(args_start, args_count);
                    self.control = Control::Expr(args[args_idx as usize]);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::PerformArgsK {
                        effect,
                        done,
                        args_start,
                        args_idx: args_idx + 1,
                        args_count,
                        env,
                        k,
                    });
                } else {
                    // Pop PerformArgsK before calling do_perform so that the
                    // captured continuation doesn't include PerformArgsK itself
                    self.cont = k;
                    self.do_perform(effect, done, ast)?;
                }
            }
        }

        Ok(())
    }

    fn handle_return(&mut self, val: JSValue, _ast: &AstArena) -> Result<()> {
        let mut k = self.cont;
        loop {
            let Some(kont) = self.conts.get(k) else {
                break;
            };
            match kont {
                Kont::Halt => {
                    self.control = Control::Halted(val);
                    return Ok(());
                }
                Kont::ReturnK { env, k: outer } => {
                    self.env = *env;
                    self.cont = *outer;
                    self.control = Control::Value(val);
                    return Ok(());
                }
                _ => {
                    if let Some(outer) = kont.outer() {
                        k = outer;
                    } else {
                        break;
                    }
                }
            }
        }

        self.control = Control::Halted(val);
        Ok(())
    }

    /// The frame of the innermost loop whose body is running.
    fn innermost_loop_body(&self, word: &str) -> Result<ContId> {
        let mut k = self.cont;
        loop {
            let kont = self
                .conts
                .get(k)
                .ok_or(JSError::InternalError("Invalid continuation"))?;
            if kont.is_loop_body() {
                return Ok(k);
            }
            match (kont, kont.outer()) {
                // The parser puts every `break` inside a loop, but a handler
                // can keep a `resume` and call it after the loop has ended.
                (Kont::ReturnK { .. }, _) | (_, None) => {
                    return Err(JSError::Message(format!(
                        "`{word}` ran after its loop had ended"
                    )));
                }
                (_, Some(outer)) => k = outer,
            }
        }
    }

    /// Evaluates the arguments of a call to `callee`, or calls it at once when
    /// there are none.
    fn start_args(
        &mut self,
        callee: Callee,
        (args_start, args_count): (u32, u16),
        env: EnvId,
        k: ContId,
        ast: &AstArena,
    ) -> Result<()> {
        let Some(first) = ast.get_expr_list(args_start, args_count).first() else {
            return self.call(callee, Vec::new(), k, ast);
        };
        self.control = Control::Expr(*first);
        self.env = env;
        self.cont = self.conts.alloc(Kont::ArgsK {
            callee,
            done: Vec::with_capacity(args_count as usize),
            args_start,
            args_idx: 1,
            args_count,
            env,
            k,
        });
        Ok(())
    }

    /// What `receiver.name(..)` calls: the function in a field of a struct, or
    /// a builtin method of any other value.
    fn member_callee(&self, receiver: JSValue, name: StrId) -> Result<Callee> {
        if let JSValue::Object(_) | JSValue::Struct(_) = receiver {
            return self.get_property(receiver, name).map(Callee::Value);
        }
        Method::lookup(receiver.kind(), self.name_text(name))
            .map(|method| Callee::Method { receiver, method })
            .ok_or_else(|| {
                self.name_fault(&format!("{} has no method", receiver.kind()), name)
            })
    }

    fn call(
        &mut self,
        callee: Callee,
        args: Vec<JSValue>,
        k: ContId,
        ast: &AstArena,
    ) -> Result<()> {
        match callee {
            Callee::Value(value) => self.call_function(value, args, k, ast),
            Callee::Method { receiver, method } => {
                self.control = Control::Value(self.call_method(receiver, method, &args)?);
                self.cont = k;
                Ok(())
            }
            Callee::Variant(variant) => {
                let count = self
                    .payload_shape(variant)
                    .ok_or(JSError::InternalError("a call to an unknown variant"))?
                    .len();
                Arity::Exactly(count).check(args.len(), || {
                    format!("`{}`", self.variant_name(variant))
                })?;
                self.control = Control::Value(self.new_variant(variant, args));
                self.cont = k;
                Ok(())
            }
            Callee::NewMap => {
                Arity::Exactly(0).check(args.len(), || "`Map::new`".to_string())?;
                self.control = Control::Value(self.new_map(MapData::default()));
                self.cont = k;
                Ok(())
            }
        }
    }

    fn call_method(
        &mut self,
        receiver: JSValue,
        method: Method,
        args: &[JSValue],
    ) -> Result<JSValue> {
        method
            .arity()
            .check(args.len(), || format!("`{}`", method.name()))?;
        match (method, receiver) {
            (Method::Push, JSValue::Array(id)) => {
                self.array_elements_mut(id)?.push(args[0]);
                self.growth_bytes += crate::heap::PER_ENTRY;
                Ok(JSValue::Unit)
            }
            (Method::Len, JSValue::Array(id)) => length_value(self.array_elements(id)?.len()),
            (Method::Len, JSValue::String(id)) => {
                let text = self
                    .strings
                    .get(id)
                    .ok_or(JSError::InternalError("dangling string id"))?;
                length_value(text.chars().count())
            }
            (Method::Len, JSValue::Map(id)) => length_value(self.map_data(id)?.len()),
            (Method::Insert, JSValue::Map(id)) => {
                let old = self.map_data_mut(id)?.insert(map_key(args[0])?, args[1]);
                if old.is_none() {
                    self.growth_bytes += 2 * crate::heap::PER_ENTRY;
                }
                Ok(self.option(old))
            }
            (Method::Get, JSValue::Map(id)) => {
                let value = self.map_data(id)?.get(map_key(args[0])?);
                Ok(self.option(value))
            }
            (Method::Remove, JSValue::Map(id)) => {
                let old = self.map_data_mut(id)?.remove(map_key(args[0])?);
                Ok(self.option(old))
            }
            (Method::ContainsKey, JSValue::Map(id)) => {
                let value = self.map_data(id)?.get(map_key(args[0])?);
                Ok(JSValue::Bool(value.is_some()))
            }
            (Method::Keys, JSValue::Map(id)) => {
                let keys: Vec<JSValue> = self.map_data(id)?.iter().map(|(key, _)| key.value()).collect();
                self.growth_bytes += crate::heap::PER_ENTRY * keys.len() as u64;
                let mut array = Object::array();
                array.kind = ObjectKind::Array(ArrayData { elements: keys });
                Ok(JSValue::Array(self.alloc_object(array)))
            }
            _ => Err(JSError::InternalError("a method of another kind of value")),
        }
    }

    fn map_data(&self, id: ObjId) -> Result<&MapData> {
        match self.objects.get(id.into_arena_id()).map(|obj| &obj.kind) {
            Some(ObjectKind::Map(data)) => Ok(data),
            _ => Err(JSError::InternalError("map value without map data")),
        }
    }

    fn map_data_mut(&mut self, id: ObjId) -> Result<&mut MapData> {
        match self.objects.get_mut(id.into_arena_id()).map(|obj| &mut obj.kind) {
            Some(ObjectKind::Map(data)) => Ok(data),
            _ => Err(JSError::InternalError("map value without map data")),
        }
    }

    /// `Option::Some(value)` or `Option::None`
    fn option(&mut self, value: Option<JSValue>) -> JSValue {
        match value {
            Some(value) => self.new_variant(prelude::SOME, vec![value]),
            None => self.new_variant(prelude::NONE, Vec::new()),
        }
    }

    fn array_elements(&self, id: ObjId) -> Result<&Vec<JSValue>> {
        self.objects
            .get(id.into_arena_id())
            .and_then(Object::as_array)
            .map(|data| &data.elements)
            .ok_or(JSError::InternalError("array value without array data"))
    }

    fn array_elements_mut(&mut self, id: ObjId) -> Result<&mut Vec<JSValue>> {
        self.objects
            .get_mut(id.into_arena_id())
            .and_then(Object::as_array_mut)
            .map(|data| &mut data.elements)
            .ok_or(JSError::InternalError("array value without array data"))
    }

    fn call_function(
        &mut self,
        callee: JSValue,
        args: Vec<JSValue>,
        k: ContId,
        ast: &AstArena,
    ) -> Result<()> {
        let obj_id = match callee {
            JSValue::Function(id) => id,
            JSValue::Native(native_fn) => {
                native_fn
                    .arity()
                    .check(args.len(), || format!("`Math::{}`", native_fn.name()))?;
                self.control = Control::Value(call_native(native_fn, &args)?);
                self.cont = k;
                return Ok(());
            }
            JSValue::Continuation(cont_id, env_id, handler) => {
                Arity::Exactly(1).check(args.len(), || "continuation".to_string())?;
                let value = args[0];

                // Rebase the captured continuation so that when it reaches
                // the matched HandlerK, it returns to our current continuation
                // (k) instead of continuing past the handler.
                let rebased_cont = self.rebase_continuation(cont_id, handler, k)?;
                self.cont = rebased_cont;
                self.env = env_id;
                self.control = Control::Value(value);
                return Ok(());
            }
            _ => return Err(JSError::type_error("not a function")),
        };

        let obj = self
            .objects
            .get(obj_id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid function object"))?;

        match &obj.kind {
            ObjectKind::Function(func_data) => {
                let func_data = *func_data;

                self.check_function_arity(&func_data, args.len())?;
                let params = ast.get_param_list(func_data.params_start, func_data.params_count);
                let call_env = self
                    .envs
                    .extend_with_pairs(func_data.env, params.iter().copied().zip(args));

                self.cont = self.conts.alloc(Kont::ReturnK { env: self.env, k });

                self.env = call_env;

                self.control = Control::Expr(func_data.body);
            }

            _ => return Err(JSError::type_error("not a function")),
        }

        Ok(())
    }

    /// Faults unless `func` declares exactly `got` parameters.
    pub(crate) fn check_function_arity(&self, func: &FunctionData, got: usize) -> Result<()> {
        Arity::Exactly(func.params_count as usize).check(got, || {
            match func.name.and_then(|name| self.strings.get(name)) {
                Some(name) => format!("`{name}`"),
                None => "function".to_string(),
            }
        })
    }

    fn apply_unary(&mut self, op: UnaryOp, val: JSValue) -> Result<JSValue> {
        match op {
            UnaryOp::Neg => match val {
                JSValue::Int(n) => n.checked_neg().map(JSValue::Int).ok_or_else(|| {
                    JSError::fault(FaultKind::Overflow, format!("i64 overflow in -({n})"))
                }),
                JSValue::Float(f) => Ok(JSValue::Float(-f)),
                _ => Err(number_fault(op, val)),
            },
            UnaryOp::Not => match val {
                JSValue::Bool(b) => Ok(JSValue::Bool(!b)),
                _ => Err(JSError::Message(format!(
                    "`!` takes a boolean, got {}",
                    val.kind()
                ))),
            },
            UnaryOp::ToI64 => match val {
                JSValue::Int(_) => Ok(val),
                JSValue::Float(f) => truncate(f).map(JSValue::Int),
                _ => Err(number_fault(op, val)),
            },
            UnaryOp::ToF64 => match val {
                JSValue::Int(n) => Ok(JSValue::Float(n as f64)),
                JSValue::Float(_) => Ok(val),
                _ => Err(number_fault(op, val)),
            },
        }
    }

    /// `&&` and `||` after the left operand. A left operand that decides
    /// the result is the result. Otherwise the right operand runs, and
    /// `apply_binary` checks that it is a boolean too.
    fn short_circuit(
        &mut self,
        op: BinaryOp,
        left: JSValue,
        right: ExprId,
        env: EnvId,
        k: ContId,
    ) -> Result<()> {
        let decides = boolean_operand(op, left)? == (op == BinaryOp::Or);
        if decides {
            self.control = Control::Value(left);
            self.cont = k;
        } else {
            self.control = Control::Expr(right);
            self.env = env;
            self.cont = self.conts.alloc(Kont::BinaryRightK { op, left, k });
        }
        Ok(())
    }

    fn apply_binary(&mut self, op: BinaryOp, left: JSValue, right: JSValue) -> Result<JSValue> {
        match op {
            BinaryOp::Add => {
                if let (JSValue::String(_), JSValue::String(_)) = (left, right) {
                    let joined = self.to_string(left) + &self.to_string(right);
                    return Ok(JSValue::String(self.strings.intern(&joined)));
                }
                arithmetic(op, left, right, i64::checked_add, |l, r| l + r)
            }
            BinaryOp::Sub => arithmetic(op, left, right, i64::checked_sub, |l, r| l - r),
            BinaryOp::Mul => arithmetic(op, left, right, i64::checked_mul, |l, r| l * r),
            BinaryOp::Div => arithmetic(op, left, right, i64::checked_div, |l, r| l / r),
            BinaryOp::Mod => arithmetic(op, left, right, i64::checked_rem, |l, r| l % r),

            BinaryOp::Eq => self.equals(left, right).map(JSValue::Bool),
            BinaryOp::Ne => self.equals(left, right).map(|equal| JSValue::Bool(!equal)),
            BinaryOp::Lt => self
                .compare(left, right)
                .map(|o| JSValue::Bool(o.is_some_and(Ordering::is_lt))),
            BinaryOp::Le => self
                .compare(left, right)
                .map(|o| JSValue::Bool(o.is_some_and(Ordering::is_le))),
            BinaryOp::Gt => self
                .compare(left, right)
                .map(|o| JSValue::Bool(o.is_some_and(Ordering::is_gt))),
            BinaryOp::Ge => self
                .compare(left, right)
                .map(|o| JSValue::Bool(o.is_some_and(Ordering::is_ge))),

            BinaryOp::And | BinaryOp::Or => {
                let l = boolean_operand(op, left)?;
                let r = boolean_operand(op, right)?;
                Ok(JSValue::Bool(if op == BinaryOp::And {
                    l && r
                } else {
                    l || r
                }))
            }
        }
    }

    /// `==` and `!=` on primitives, and on tuples, structs and enums by their
    /// content. Other values fault, and so do values of different types. Match
    /// patterns use `same_primitive`, which does not fault.
    ///
    /// A pair that is met again counts as equal, because the first time decides
    /// it. So two cyclic values are equal when no path through them finds a
    /// difference, and shared parts are compared once.
    fn equals(&self, left: JSValue, right: JSValue) -> Result<bool> {
        let mut equal = true;
        let mut met = HashSet::new();
        // A program can nest values deeper than the native stack allows.
        let mut pairs = vec![(left, right)];
        while let Some((left, right)) = pairs.pop() {
            if left.kind() != right.kind() {
                return Err(compare_fault(left, right));
            }
            if left.kind().is_primitive() {
                equal &= same_primitive(left, right);
                continue;
            }
            if let (Some(l), Some(r)) = (left.as_object(), right.as_object())
                && !met.insert((l, r))
            {
                continue;
            }
            let (l, r) = match (left, right) {
                (JSValue::Tuple(l), JSValue::Tuple(r)) => {
                    let (l, r) = (self.tuple_elements(l)?, self.tuple_elements(r)?);
                    if l.len() != r.len() {
                        return Err(JSError::Message(format!(
                            "cannot compare a tuple of {} with a tuple of {}",
                            l.len(),
                            r.len()
                        )));
                    }
                    (l, r)
                }
                (JSValue::Struct(l), JSValue::Struct(r)) => {
                    let (l, r) = (self.struct_data(l)?, self.struct_data(r)?);
                    self.check_same_type(l.def, r.def)?;
                    (&l.fields[..], &r.fields[..])
                }
                (JSValue::Enum(l), JSValue::Enum(r)) => {
                    let (l, r) = (self.enum_data(l)?, self.enum_data(r)?);
                    self.check_same_type(l.variant.def, r.variant.def)?;
                    if l.variant != r.variant {
                        equal = false;
                        continue;
                    }
                    (&l.payload[..], &r.payload[..])
                }
                _ => return Err(compare_fault(left, right)),
            };
            pairs.extend(l.iter().copied().zip(r.iter().copied()).rev());
        }
        Ok(equal)
    }

    fn check_same_type(&self, left: TypeDefId, right: TypeDefId) -> Result<()> {
        if left == right {
            return Ok(());
        }
        Err(JSError::Message(format!(
            "cannot compare `{}` with `{}`",
            self.type_name(left),
            self.type_name(right)
        )))
    }

    pub(crate) fn struct_data(&self, id: ObjId) -> Result<&StructData> {
        match self.objects.get(id.into_arena_id()).map(|obj| &obj.kind) {
            Some(ObjectKind::Struct(data)) => Ok(data),
            _ => Err(JSError::InternalError("struct value without struct data")),
        }
    }

    pub(crate) fn enum_data(&self, id: ObjId) -> Result<&EnumData> {
        match self.objects.get(id.into_arena_id()).map(|obj| &obj.kind) {
            Some(ObjectKind::Enum(data)) => Ok(data),
            _ => Err(JSError::InternalError("enum value without enum data")),
        }
    }

    // Declared types

    pub(crate) fn type_name(&self, id: TypeDefId) -> &str {
        let declared = self.types.get(id);
        debug_assert!(declared.is_some(), "{id:?} is not in the table");
        declared.map_or("?", |declared| self.name_text(declared.name))
    }

    /// The variant that `scope::name` names. `None` if `scope` is no type.
    pub(crate) fn find_variant(&self, scope: StrId, name: StrId) -> Result<Option<VariantId>> {
        let Some(def) = self.types.find(scope) else {
            return Ok(None);
        };
        if self.types.variants(def).is_none() {
            return Err(JSError::Message(format!(
                "`{}` is a struct and has no variants",
                self.type_name(def)
            )));
        }
        match self.types.find_variant(def, name) {
            Some(variant) => Ok(Some(variant)),
            None => Err(self.name_fault(
                &format!("`{}` has no variant", self.type_name(def)),
                name,
            )),
        }
    }

    fn is_map_new(&self, scope: StrId, name: StrId) -> bool {
        (self.name_text(scope), self.name_text(name)) == ("Map", "new")
    }

    /// What a call to the path `scope::name` makes, or `None` if the path is no
    /// constructor.
    fn constructor(&self, scope: StrId, name: StrId) -> Result<Option<Callee>> {
        match self.find_variant(scope, name)? {
            Some(variant) => match self.payload_shape(variant) {
                Some(PayloadShape::Tuple(_)) => Ok(Some(Callee::Variant(variant))),
                _ => Err(self.variant_form_fault(variant)),
            },
            None if self.is_map_new(scope, name) => Ok(Some(Callee::NewMap)),
            None => Ok(None),
        }
    }

    fn path_fault(&self, scope: StrId, name: StrId) -> JSError {
        let (scope, name) = (self.name_text(scope), self.name_text(name));
        JSError::Message(format!("unknown path `{scope}::{name}`"))
    }

    /// The struct `name`, or the variant `scope::name` with named fields.
    pub(crate) fn find_record(&self, scope: Option<StrId>, name: StrId) -> Result<RecordId> {
        let Some(scope) = scope else {
            let def = self
                .types
                .find(name)
                .ok_or_else(|| self.name_fault("unknown type", name))?;
            if self.types.fields(def).is_none() {
                return Err(JSError::Message(format!(
                    "`{}` is an enum, name one of its variants",
                    self.type_name(def)
                )));
            }
            return Ok(RecordId::Struct(def));
        };
        let variant = self
            .find_variant(scope, name)?
            .ok_or_else(|| self.path_fault(scope, name))?;
        match self.payload_shape(variant) {
            Some(PayloadShape::Struct(_)) => Ok(RecordId::Variant(variant)),
            _ => Err(self.variant_form_fault(variant)),
        }
    }

    pub(crate) fn record_name(&self, record: RecordId) -> String {
        match record {
            RecordId::Struct(def) => self.type_name(def).to_string(),
            RecordId::Variant(variant) => self.variant_name(variant),
        }
    }

    /// The place of each field in `given`, or the fault that they are not the
    /// fields of `record`.
    pub(crate) fn slots(
        &self,
        record: RecordId,
        given: impl IntoIterator<Item = StrId>,
        rest: bool,
    ) -> Result<Vec<usize>> {
        let fields = self
            .types
            .field_names(record)
            .ok_or(JSError::InternalError("a literal of an unknown type"))?;
        field_slots(&fields, given, rest).map_err(|mismatch| {
            let record = self.record_name(record);
            JSError::Message(match mismatch {
                FieldMismatch::Unknown(name) => {
                    format!("`{record}` has no field `{}`", self.name_text(name))
                }
                FieldMismatch::Repeated(name) => {
                    format!("the field `{}` is given twice", self.name_text(name))
                }
                FieldMismatch::Missing(name) => {
                    format!("`{record}` needs its field `{}`", self.name_text(name))
                }
            })
        })
    }

    /// A variant is written in another way than its payload asks for.
    pub(crate) fn variant_form_fault(&self, variant: VariantId) -> JSError {
        let name = self.variant_name(variant);
        JSError::Message(match self.payload_shape(variant) {
            Some(PayloadShape::Tuple(_)) => format!("`{name}` is written `{name}(..)`"),
            Some(PayloadShape::Struct(_)) => format!("`{name}` is written `{name} {{ .. }}`"),
            Some(PayloadShape::Unit) | None => format!("`{name}` holds no values"),
        })
    }

    fn unit_variant(&mut self, variant: VariantId) -> Result<JSValue> {
        match self.payload_shape(variant) {
            Some(PayloadShape::Unit) => Ok(self.new_variant(variant, Vec::new())),
            _ => Err(self.variant_form_fault(variant)),
        }
    }

    fn alloc_object(&mut self, object: Object) -> ObjId {
        ObjId(self.objects.alloc(object).index() as u32)
    }

    fn new_record(&mut self, record: RecordId, fields: Vec<JSValue>) -> JSValue {
        match record {
            RecordId::Struct(def) => self.new_struct(def, fields),
            RecordId::Variant(variant) => self.new_variant(variant, fields),
        }
    }

    /// `fields` must have a value for each field of `def`, in declaration
    /// order.
    pub(crate) fn new_struct(&mut self, def: TypeDefId, fields: Vec<JSValue>) -> JSValue {
        debug_assert_eq!(self.types.fields(def).map(<[_]>::len), Some(fields.len()));
        self.growth_bytes += crate::heap::PER_ENTRY * fields.len() as u64;
        JSValue::Struct(self.alloc_object(Object::structure(def, fields)))
    }

    pub(crate) fn new_map(&mut self, data: MapData) -> JSValue {
        self.growth_bytes += 2 * crate::heap::PER_ENTRY * data.len() as u64;
        JSValue::Map(self.alloc_object(Object::map(data)))
    }

    /// `payload` must have each value that `variant` holds, in declaration
    /// order.
    pub(crate) fn new_variant(&mut self, variant: VariantId, payload: Vec<JSValue>) -> JSValue {
        debug_assert_eq!(
            self.payload_shape(variant).map(PayloadShape::len),
            Some(payload.len())
        );
        self.growth_bytes += crate::heap::PER_ENTRY * payload.len() as u64;
        JSValue::Enum(self.alloc_object(Object::variant(variant, payload)))
    }

    fn tuple_elements(&self, id: ObjId) -> Result<&[JSValue]> {
        match self.objects.get(id.into_arena_id()).map(|obj| &obj.kind) {
            Some(ObjectKind::Tuple(elements)) => Ok(elements),
            _ => Err(JSError::InternalError("tuple value without tuple data")),
        }
    }

    /// `<`, `<=`, `>`, `>=` order two i64, two f64, or two strings. `None` is
    /// an unordered pair, one with NaN, for which all four are false.
    fn compare(&self, left: JSValue, right: JSValue) -> Result<Option<Ordering>> {
        if let (JSValue::String(l), JSValue::String(r)) = (left, right) {
            let text = |id| self.strings.get(id).unwrap_or("");
            return Ok(Some(text(l).cmp(text(r))));
        }
        match (left, right) {
            (JSValue::Int(l), JSValue::Int(r)) => Ok(Some(l.cmp(&r))),
            (JSValue::Float(l), JSValue::Float(r)) => Ok(l.partial_cmp(&r)),
            _ => Err(compare_fault(left, right)),
        }
    }

    /// The place of a field in the struct `id`.
    fn field_slot(&self, id: ObjId, name: StrId) -> Result<(TypeDefId, usize)> {
        let def = self.struct_data(id)?.def;
        let fields = self.types.fields(def).unwrap_or(&[]);
        let slot = fields.iter().position(|field| field.name == name);
        slot.map(|slot| (def, slot)).ok_or_else(|| {
            self.name_fault(&format!("`{}` has no field", self.type_name(def)), name)
        })
    }

    fn get_property(&self, obj: JSValue, property: StrId) -> Result<JSValue> {
        if let JSValue::Struct(id) = obj {
            let (_, slot) = self.field_slot(id, property)?;
            return Ok(self.struct_data(id)?.fields[slot]);
        }
        let JSValue::Object(id) = obj else {
            return Err(self.property_fault(obj, property));
        };
        self.objects
            .get(id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid object"))?
            .get(property)
            .ok_or_else(|| self.property_fault(obj, property))
    }

    fn property_fault(&self, obj: JSValue, property: StrId) -> JSError {
        self.name_fault(&format!("{} has no property", obj.kind()), property)
    }

    fn set_field(&mut self, id: ObjId, name: StrId, value: JSValue) -> Result<()> {
        let (def, slot) = self.field_slot(id, name)?;
        if !self.types.fields(def).is_some_and(|fields| fields[slot].mutable) {
            return Err(JSError::Message(format!(
                "the field `{}` of `{}` is not `mut`",
                self.name_text(name),
                self.type_name(def)
            )));
        }
        match self.objects.get_mut(id.into_arena_id()).map(|obj| &mut obj.kind) {
            Some(ObjectKind::Struct(data)) => data.fields[slot] = value,
            _ => return Err(JSError::InternalError("struct value without struct data")),
        }
        Ok(())
    }

    fn set_property(&mut self, obj: JSValue, property: StrId, value: JSValue) -> Result<()> {
        if let JSValue::Struct(id) = obj {
            return self.set_field(id, property, value);
        }
        let name = self.strings.get(property).unwrap_or("?");
        let obj_id = match obj {
            JSValue::Object(id) => id,
            JSValue::Array(_) => {
                return Err(JSError::Message(format!(
                    "cannot set property `{name}` of an array"
                )));
            }
            JSValue::Function(_) => {
                return Err(JSError::Message(format!(
                    "cannot set property `{name}` of a function"
                )));
            }
            _ => return Err(JSError::type_error("Cannot set property of non-object")),
        };

        let object = self
            .objects
            .get_mut(obj_id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid object"))?;
        if object
            .properties
            .get(&property)
            .is_some_and(|p| !p.writable)
        {
            return Err(JSError::Message(format!(
                "cannot set read-only property `{name}`"
            )));
        }
        object.set(property, value);
        Ok(())
    }

    fn get_index(&self, obj: JSValue, key: JSValue) -> Result<JSValue> {
        let arr_id = match obj {
            JSValue::Array(id) => id,
            JSValue::Object(_) | JSValue::Function(_) => {
                return self.get_property(obj, object_key(key)?);
            }
            _ => return Err(index_fault(obj)),
        };
        let elements = self.array_elements(arr_id)?;
        Ok(elements[array_slot(key, elements.len())?])
    }

    fn set_index(&mut self, obj: JSValue, key: JSValue, value: JSValue) -> Result<()> {
        let arr_id = match obj {
            JSValue::Array(id) => id,
            JSValue::Object(_) | JSValue::Function(_) => {
                return self.set_property(obj, object_key(key)?, value);
            }
            _ => return Err(index_fault(obj)),
        };
        let elements = self.array_elements_mut(arr_id)?;
        let slot = array_slot(key, elements.len())?;
        elements[slot] = value;
        Ok(())
    }

    fn try_match_arms(
        &mut self,
        val: JSValue,
        arms_start: u32,
        arms_idx: u16,
        arms_count: u16,
        env: EnvId,
        k: ContId,
        ast: &AstArena,
    ) -> Result<()> {
        let arms = ast.get_arm_list(arms_start, arms_count);

        for (arm, arms_idx) in arms.iter().zip(0..).skip(arms_idx as usize) {
            let Some(bindings) = self.match_pattern(arm.pattern, val, ast)? else {
                continue;
            };
            let match_env = self.envs.extend_with(env, bindings);
            self.env = match_env;
            match arm.guard {
                None => {
                    self.control = Control::Expr(arm.body);
                    self.cont = k;
                }
                Some(guard) => {
                    self.control = Control::Expr(guard);
                    self.cont = self.conts.alloc(Kont::GuardK {
                        scrutinee: val,
                        arms_start,
                        arms_idx,
                        arms_count,
                        match_env,
                        env,
                        k,
                    });
                }
            }
            return Ok(());
        }

        Err(JSError::fault(
            FaultKind::NoMatch,
            format!("no match arm matched {}", val.kind()),
        ))
    }

    fn match_pattern(
        &self,
        pattern_id: PatternId,
        val: JSValue,
        ast: &AstArena,
    ) -> Result<Option<HashMap<StrId, JSValue>>> {
        let pattern = ast
            .get_pattern(pattern_id)
            .ok_or(JSError::InternalError("Invalid pattern ID"))?;

        match pattern {
            Pattern::Wildcard => Ok(Some(HashMap::new())),

            Pattern::Var(name) => {
                let mut bindings = HashMap::new();
                bindings.insert(name, val);
                Ok(Some(bindings))
            }

            Pattern::Literal(expr_id) => {
                let lit_val = self.eval_literal(expr_id, ast)?;
                if same_primitive(val, lit_val) {
                    Ok(Some(HashMap::new()))
                } else {
                    Ok(None)
                }
            }

            Pattern::Array {
                elems_start,
                elems_count,
            } => {
                let arr_id = match val {
                    JSValue::Array(id) => id,
                    _ => return Ok(None),
                };

                let arr_obj = self
                    .objects
                    .get(arr_id.into_arena_id())
                    .ok_or(JSError::InternalError("Invalid array"))?;

                let elements = match &arr_obj.kind {
                    ObjectKind::Array(data) => &data.elements,
                    _ => return Ok(None),
                };

                let patterns = ast.get_pattern_list(elems_start, elems_count);
                self.match_elements(patterns, elements, ast)
            }

            Pattern::Tuple {
                elems_start,
                elems_count,
            } => {
                let JSValue::Tuple(id) = val else {
                    return Ok(None);
                };
                let patterns = ast.get_pattern_list(elems_start, elems_count);
                self.match_elements(patterns, self.tuple_elements(id)?, ast)
            }

            Pattern::Object {
                fields_start,
                fields_count,
            } => {
                let obj_id = match val {
                    JSValue::Object(id) => id,
                    _ => return Ok(None),
                };

                let obj = self
                    .objects
                    .get(obj_id.into_arena_id())
                    .ok_or(JSError::InternalError("Invalid object"))?;

                let fields = ast.get_pattern_field_list(fields_start, fields_count);

                let mut all_bindings = HashMap::new();
                for field in fields {
                    // Structural matching: every key in the pattern must exist
                    // on the value, so {ok} and {err} arms discriminate.
                    let Some(prop_val) = obj.get(field.key) else {
                        return Ok(None);
                    };
                    match self.match_pattern(field.pattern, prop_val, ast)? {
                        Some(bindings) => all_bindings.extend(bindings),
                        None => return Ok(None),
                    }
                }

                Ok(Some(all_bindings))
            }

            Pattern::Struct {
                scope,
                name,
                fields_start,
                fields_count,
                rest,
            } => {
                let record = self.find_record(scope, name)?;
                let fields = ast.get_pattern_field_list(fields_start, fields_count);
                let slots = self.slots(record, fields.iter().map(|field| field.key), rest)?;
                let values = match (record, val) {
                    (RecordId::Struct(def), JSValue::Struct(id)) => {
                        let data = self.struct_data(id)?;
                        (data.def == def).then_some(&data.fields)
                    }
                    (RecordId::Variant(variant), JSValue::Enum(id)) => {
                        let data = self.enum_data(id)?;
                        (data.variant == variant).then_some(&data.payload)
                    }
                    _ => None,
                };
                let Some(values) = values else {
                    return Ok(None);
                };
                let mut all_bindings = HashMap::new();
                for (field, slot) in fields.iter().zip(slots) {
                    match self.match_pattern(field.pattern, values[slot], ast)? {
                        Some(bindings) => all_bindings.extend(bindings),
                        None => return Ok(None),
                    }
                }
                Ok(Some(all_bindings))
            }

            Pattern::Variant {
                scope,
                name,
                elems_start,
                elems_count,
            } => {
                let variant = self
                    .find_variant(scope, name)?
                    .ok_or_else(|| self.path_fault(scope, name))?;
                match (self.payload_shape(variant), elems_count) {
                    (Some(PayloadShape::Unit), 0) => {}
                    (Some(PayloadShape::Tuple(count)), 1..) => {
                        Arity::Exactly(*count as usize).check(elems_count as usize, || {
                            format!("`{}`", self.variant_name(variant))
                        })?;
                    }
                    _ => return Err(self.variant_form_fault(variant)),
                }
                let JSValue::Enum(id) = val else {
                    return Ok(None);
                };
                let data = self.enum_data(id)?;
                if data.variant != variant {
                    return Ok(None);
                }
                let patterns = ast.get_pattern_list(elems_start, elems_count);
                self.match_elements(patterns, &data.payload, ast)
            }
        }
    }

    fn match_elements(
        &self,
        patterns: &[PatternId],
        elements: &[JSValue],
        ast: &AstArena,
    ) -> Result<Option<HashMap<StrId, JSValue>>> {
        if patterns.len() != elements.len() {
            return Ok(None);
        }
        let mut all_bindings = HashMap::new();
        for (pattern, element) in patterns.iter().zip(elements) {
            match self.match_pattern(*pattern, *element, ast)? {
                Some(bindings) => all_bindings.extend(bindings),
                None => return Ok(None),
            }
        }
        Ok(Some(all_bindings))
    }

    fn eval_literal(&self, expr_id: ExprId, ast: &AstArena) -> Result<JSValue> {
        let expr = ast
            .get_expr(expr_id)
            .ok_or(JSError::InternalError("Invalid expression ID"))?;

        match expr {
            Expr::Unit => Ok(JSValue::Unit),
            Expr::Bool(b) => Ok(JSValue::Bool(b)),
            Expr::Int(n) => Ok(JSValue::Int(n)),
            Expr::Float(f) => Ok(JSValue::Float(f)),
            Expr::String(str_id) => Ok(JSValue::String(str_id)),
            _ => Err(JSError::InternalError("Expected literal in pattern")),
        }
    }

    fn do_perform(&mut self, effect: StrId, args: Vec<JSValue>, ast: &AstArena) -> Result<()> {
        let mut k = self.cont;
        loop {
            if let Some(kont) = self.conts.get(k).cloned() {
                match kont {
                    Kont::Halt => {
                        self.control = Control::Suspend { effect, args };
                        return Ok(());
                    }
                    Kont::HandlerK {
                        clauses_start,
                        clauses_count,
                        env,
                        return_body: _,
                        return_param: _,
                        k: kk,
                    } => {
                        let clauses = ast.get_effect_clause_list(clauses_start, clauses_count);
                        let Some(clause) = clauses.iter().find(|c| c.effect == effect) else {
                            k = kk;
                            continue;
                        };
                        let params = ast.get_param_list(clause.params_start, clause.params_count);
                        let handler_name =
                            || format!("`{}!` handler", self.strings.get(effect).unwrap_or("?"));
                        let Some((&resume_param, arg_params)) = params.split_last() else {
                            return Err(JSError::Message(format!(
                                "{} has no resume parameter",
                                handler_name()
                            )));
                        };
                        Arity::Exactly(arg_params.len()).check(args.len(), handler_name)?;

                        let resume = JSValue::Continuation(self.cont, self.env, k);
                        let bindings = arg_params
                            .iter()
                            .copied()
                            .zip(args)
                            .chain([(resume_param, resume)])
                            .collect();
                        let clause_env = self.envs.extend_with(env, bindings);
                        self.env = clause_env;
                        self.control = Control::Expr(clause.body);
                        self.cont = kk;
                        return Ok(());
                    }
                    other => {
                        k = other.outer().unwrap();
                    }
                }
            }
        }
    }

    /// Rebase a captured continuation so that when it reaches `handler`, the
    /// HandlerK that caught the effect, it returns to `new_return_k` after
    /// applying the return clause. Every frame in between is rebuilt,
    /// including inner handlers for other effects, so the resumed value flows
    /// through all of them before the handler's return clause sees it.
    fn rebase_continuation(
        &mut self,
        cont: ContId,
        handler: ContId,
        new_return_k: ContId,
    ) -> Result<ContId> {
        let mut frames = Vec::new();
        let mut current = cont;
        loop {
            let step = self
                .conts
                .get(current)
                .and_then(|kont| Some((kont.clone(), kont.outer()?)));
            debug_assert!(
                step.is_some(),
                "handler {handler:?} is not on the chain captured at {cont:?}"
            );
            let Some((kont, outer)) = step else {
                return Err(JSError::InternalError(
                    "resumed continuation does not reach its handler",
                ));
            };
            frames.push(kont);
            if current == handler {
                break;
            }
            current = outer;
        }
        debug_assert!(
            matches!(frames.last(), Some(Kont::HandlerK { .. })),
            "resume delimiter {handler:?} is not a handler frame"
        );

        let mut result = new_return_k;
        while let Some(kont) = frames.pop() {
            result = self.rebuild_kont_with_k(kont, result);
        }
        Ok(result)
    }

    /// Rebuild a continuation with a new outer continuation k
    fn rebuild_kont_with_k(&mut self, kont: Kont, new_k: ContId) -> ContId {
        let new_kont = match kont {
            Kont::Halt => Kont::Halt,
            Kont::UnaryK { op, .. } => Kont::UnaryK { op, k: new_k },
            Kont::BinaryLeftK { op, right, env, .. } => Kont::BinaryLeftK {
                op,
                right,
                env,
                k: new_k,
            },
            Kont::BinaryRightK { op, left, .. } => Kont::BinaryRightK { op, left, k: new_k },
            Kont::AndK { right, env, .. } => Kont::AndK {
                right,
                env,
                k: new_k,
            },
            Kont::OrK { right, env, .. } => Kont::OrK {
                right,
                env,
                k: new_k,
            },
            Kont::MemberK { property, .. } => Kont::MemberK { property, k: new_k },
            Kont::IndexObjK { index, env, .. } => Kont::IndexObjK {
                index,
                env,
                k: new_k,
            },
            Kont::IndexKeyK { obj, .. } => Kont::IndexKeyK { obj, k: new_k },
            Kont::AssignVarK { name, env, .. } => Kont::AssignVarK {
                name,
                env,
                k: new_k,
            },
            Kont::AssignMemberObjK {
                property,
                value,
                env,
                ..
            } => Kont::AssignMemberObjK {
                property,
                value,
                env,
                k: new_k,
            },
            Kont::AssignMemberValK { obj, property, .. } => Kont::AssignMemberValK {
                obj,
                property,
                k: new_k,
            },
            Kont::AssignIndexObjK {
                index, value, env, ..
            } => Kont::AssignIndexObjK {
                index,
                value,
                env,
                k: new_k,
            },
            Kont::AssignIndexKeyK {
                obj, value, env, ..
            } => Kont::AssignIndexKeyK {
                obj,
                value,
                env,
                k: new_k,
            },
            Kont::AssignIndexValK { obj, key, .. } => Kont::AssignIndexValK { obj, key, k: new_k },
            Kont::IfK {
                consequent,
                alternate,
                env,
                ..
            } => Kont::IfK {
                consequent,
                alternate,
                env,
                k: new_k,
            },
            Kont::WhileK {
                test, body, env, ..
            } => Kont::WhileK {
                test,
                body,
                env,
                k: new_k,
            },
            Kont::WhileBodyK {
                test, body, env, ..
            } => Kont::WhileBodyK {
                test,
                body,
                env,
                k: new_k,
            },
            Kont::ForInK {
                name, body, env, ..
            } => Kont::ForInK {
                name,
                body,
                env,
                k: new_k,
            },
            Kont::ForInBodyK {
                name,
                body,
                array,
                next,
                length,
                env,
                ..
            } => Kont::ForInBodyK {
                name,
                body,
                array,
                next,
                length,
                env,
                k: new_k,
            },
            Kont::RangeStartK {
                name,
                end,
                body,
                env,
                ..
            } => Kont::RangeStartK {
                name,
                end,
                body,
                env,
                k: new_k,
            },
            Kont::RangeEndK {
                name,
                start,
                body,
                env,
                ..
            } => Kont::RangeEndK {
                name,
                start,
                body,
                env,
                k: new_k,
            },
            Kont::RangeBodyK {
                name,
                next,
                end,
                body,
                env,
                ..
            } => Kont::RangeBodyK {
                name,
                next,
                end,
                body,
                env,
                k: new_k,
            },
            Kont::CalleeK {
                args_start,
                args_count,
                env,
                ..
            } => Kont::CalleeK {
                args_start,
                args_count,
                env,
                k: new_k,
            },
            Kont::ReceiverK {
                name,
                args_start,
                args_count,
                env,
                ..
            } => Kont::ReceiverK {
                name,
                args_start,
                args_count,
                env,
                k: new_k,
            },
            Kont::ArgsK {
                callee,
                done,
                args_start,
                args_idx,
                args_count,
                env,
                ..
            } => Kont::ArgsK {
                callee,
                done,
                args_start,
                args_idx,
                args_count,
                env,
                k: new_k,
            },
            Kont::ReturnK { env, .. } => Kont::ReturnK { env, k: new_k },
            Kont::ReturnExprK { .. } => Kont::ReturnExprK { k: new_k },
            Kont::SequenceK {
                kind,
                done,
                elems_start,
                elems_idx,
                elems_count,
                env,
                ..
            } => Kont::SequenceK {
                kind,
                done,
                elems_start,
                elems_idx,
                elems_count,
                env,
                k: new_k,
            },
            Kont::ObjectK {
                done,
                props_start,
                props_idx,
                props_count,
                env,
                ..
            } => Kont::ObjectK {
                done,
                props_start,
                props_idx,
                props_count,
                env,
                k: new_k,
            },
            Kont::StructK {
                record,
                done,
                props_start,
                props_idx,
                props_count,
                env,
                ..
            } => Kont::StructK {
                record,
                done,
                props_start,
                props_idx,
                props_count,
                env,
                k: new_k,
            },
            Kont::LetK { name, env, .. } => Kont::LetK {
                name,
                env,
                k: new_k,
            },
            Kont::BlockK {
                block,
                stmts_idx,
                env,
                ..
            } => Kont::BlockK {
                block,
                stmts_idx,
                env,
                k: new_k,
            },
            Kont::MatchK {
                arms_start,
                arms_count,
                env,
                ..
            } => Kont::MatchK {
                arms_start,
                arms_count,
                env,
                k: new_k,
            },
            Kont::GuardK {
                scrutinee,
                arms_start,
                arms_idx,
                arms_count,
                match_env,
                env,
                ..
            } => Kont::GuardK {
                scrutinee,
                arms_start,
                arms_idx,
                arms_count,
                match_env,
                env,
                k: new_k,
            },
            Kont::HandlerK {
                clauses_start,
                clauses_count,
                env,
                return_body,
                return_param,
                ..
            } => Kont::HandlerK {
                clauses_start,
                clauses_count,
                env,
                return_body,
                return_param,
                k: new_k,
            },
            Kont::PerformArgsK {
                effect,
                done,
                args_start,
                args_idx,
                args_count,
                env,
                ..
            } => Kont::PerformArgsK {
                effect,
                done,
                args_start,
                args_idx,
                args_count,
                env,
                k: new_k,
            },
            Kont::HandleWithK { body, env, .. } => Kont::HandleWithK {
                body,
                env,
                k: new_k,
            },
        };
        self.conts.alloc(new_kont)
    }
}

/// The test of an `if`, a `while`, or a match guard.
fn condition(val: JSValue) -> Result<bool> {
    match val {
        JSValue::Bool(b) => Ok(b),
        _ => Err(JSError::Message(format!(
            "condition must be a boolean, got {}",
            val.kind()
        ))),
    }
}

fn range_bound(val: JSValue) -> Result<i64> {
    match val {
        JSValue::Int(n) => Ok(n),
        _ => Err(JSError::Message(format!(
            "a range counts over i64, got {}",
            val.kind()
        ))),
    }
}

fn boolean_operand(op: BinaryOp, val: JSValue) -> Result<bool> {
    match val {
        JSValue::Bool(b) => Ok(b),
        _ => Err(JSError::Message(format!(
            "`{}` takes booleans, got {}",
            op.symbol(),
            val.kind()
        ))),
    }
}

fn number_fault(op: UnaryOp, val: JSValue) -> JSError {
    JSError::Message(format!(
        "`{}` takes a number, got {}",
        op.symbol(),
        val.kind()
    ))
}

/// The integer part of `f`. The upper bound is 2^63 itself, excluded, because
/// `i64::MAX as f64` rounds up to it and Rust's `as` would then saturate.
fn truncate(f: f64) -> Result<i64> {
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if (-TWO_POW_63..TWO_POW_63).contains(&f) {
        Ok(f as i64)
    } else {
        Err(JSError::fault(
            FaultKind::InvalidCast,
            format!("{} does not fit i64", float_text(f)),
        ))
    }
}

/// Applies `op` to two operands of one number kind. `on_i64` returns `None`
/// for a result that does not exist or does not fit.
fn arithmetic(
    op: BinaryOp,
    left: JSValue,
    right: JSValue,
    on_i64: fn(i64, i64) -> Option<i64>,
    on_f64: fn(f64, f64) -> f64,
) -> Result<JSValue> {
    match (left, right) {
        (JSValue::Int(l), JSValue::Int(r)) => on_i64(l, r).map(JSValue::Int).ok_or_else(|| {
            let divides = matches!(op, BinaryOp::Div | BinaryOp::Mod);
            let (kind, fault) = if divides && r == 0 {
                (FaultKind::DivisionByZero, "division by zero")
            } else {
                (FaultKind::Overflow, "i64 overflow")
            };
            JSError::fault(kind, format!("{fault} in {l} {} {r}", op.symbol()))
        }),
        (JSValue::Float(l), JSValue::Float(r)) => Ok(JSValue::Float(on_f64(l, r))),
        _ if op == BinaryOp::Add => Err(JSError::Message(format!(
            "cannot add {} and {}",
            left.kind(),
            right.kind()
        ))),
        _ => Err(JSError::Message(format!(
            "`{}` takes two i64 or two f64, got {} and {}",
            op.symbol(),
            left.kind(),
            right.kind()
        ))),
    }
}

/// The slot that `key` names in an array of length `len`.
fn array_slot(key: JSValue, len: usize) -> Result<usize> {
    let JSValue::Int(index) = key else {
        return Err(JSError::Message(format!(
            "array index must be an i64, got {}",
            key.kind()
        )));
    };
    usize::try_from(index)
        .ok()
        .filter(|slot| *slot < len)
        .ok_or_else(|| {
            JSError::fault(
                FaultKind::IndexOutOfBounds,
                format!("index {index} is out of range for an array of length {len}"),
            )
        })
}

fn map_key(value: JSValue) -> Result<MapKey> {
    MapKey::from_value(value).ok_or_else(|| {
        JSError::Message(format!(
            "the key of a map is a bool, an i64 or a str, got {}",
            value.kind()
        ))
    })
}

fn length_value(length: usize) -> Result<JSValue> {
    i64::try_from(length)
        .map(JSValue::Int)
        .map_err(|_| JSError::InternalError("length does not fit i64"))
}

fn object_key(key: JSValue) -> Result<StrId> {
    match key {
        JSValue::String(id) => Ok(id),
        _ => Err(JSError::Message(format!(
            "object key must be a string, got {}",
            key.kind()
        ))),
    }
}

fn index_fault(obj: JSValue) -> JSError {
    JSError::Message(format!("cannot index {}", obj.kind()))
}

/// Whether two primitives are of one kind and equal. Any other pair is not.
fn same_primitive(a: JSValue, b: JSValue) -> bool {
    match (a, b) {
        (JSValue::Unit, JSValue::Unit) => true,
        (JSValue::Bool(a), JSValue::Bool(b)) => a == b,
        (JSValue::Int(a), JSValue::Int(b)) => a == b,
        (JSValue::Float(a), JSValue::Float(b)) => a == b,
        (JSValue::String(a), JSValue::String(b)) => a == b,
        _ => false,
    }
}

fn compare_fault(left: JSValue, right: JSValue) -> JSError {
    JSError::Message(format!(
        "cannot compare {} with {}",
        left.kind(),
        right.kind()
    ))
}

impl Default for CEKH {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod fuel_slice_tests {
    use crate::runtime::{Outcome, Runtime};

    // Drive the interpreter through Runtime plumbing to avoid re-doing
    // parse/setup by hand; these tests call interpreter.run directly.
    fn setup(src: &str) -> (crate::cekh::CEKH, crate::ast::AstArena) {
        let mut rt = Runtime::new();
        let parser = crate::parser::Parser::with_state(
            src,
            rt.interpreter.strings.clone(),
            crate::ast::AstArena::new(),
        )
        .unwrap();
        let program = parser.parse_program().unwrap();
        rt.interpreter.strings = program.strings;
        rt.interpreter.fresh_exec_setup(&program.arena);
        (rt.interpreter, program.arena)
    }

    #[test]
    fn zero_allowance_preempts_without_stepping() {
        let (mut interp, ast) = setup("let x = 1;");
        let out = interp.run(&ast, 0).unwrap();
        assert!(matches!(out, Outcome::Preempted));
        assert_eq!(interp.steps_spent, 0);
    }

    #[test]
    fn small_program_finishes_under_allowance_and_reports_spent() {
        let (mut interp, ast) = setup("let x = 1;");
        let out = interp.run(&ast, 1_000_000).unwrap();
        assert!(matches!(out, Outcome::Done(_)));
        assert!(interp.steps_spent > 0);
        assert!(interp.steps_spent < 1_000_000);
    }

    #[test]
    fn infinite_loop_preempts_at_exactly_allowance() {
        let (mut interp, ast) = setup("while true { let x = 1; }");
        let out = interp.run(&ast, 500).unwrap();
        assert!(matches!(out, Outcome::Preempted));
        assert_eq!(interp.steps_spent, 500);
    }

    #[test]
    fn spent_is_deterministic_across_identical_runs() {
        let (mut a, ast_a) = setup("let mut x = 0; while x < 10 { x = x + 1; }");
        let (mut b, ast_b) = setup("let mut x = 0; while x < 10 { x = x + 1; }");
        a.run(&ast_a, 1_000_000).unwrap();
        b.run(&ast_b, 1_000_000).unwrap();
        assert_eq!(a.steps_spent, b.steps_spent);
    }
}
