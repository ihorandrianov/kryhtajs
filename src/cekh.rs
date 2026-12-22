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
use std::collections::HashMap;

use crate::arena::Arena;
use crate::arity::Arity;
use crate::ast::{AstArena, BinaryOp, Expr, ExprId, Pattern, PatternId, Stmt, StmtId, UnaryOp};
use crate::builtins::{call_native, lookup_path};
use crate::cont::{ContArena, ContId, Kont, SequenceKind};
use crate::env::{EnvArena, EnvId};
use crate::error::{JSError, Result};
use crate::object::{FunctionData, Object, ObjectKind, Property};
use crate::runtime::Outcome;
use crate::string_pool::{StrId, StringPool};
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

    /// Steps executed by the most recent `run` call. Valid after both Ok
    /// and Err returns so the scheduler can charge fuel on every path.
    pub steps_spent: u64,

    /// Logical heap meter; exact at GC, conservative between.
    pub heap: crate::heap::HeapMeter,
    /// Cumulative array-element growth in logical bytes (the one growth
    /// vector invisible to the arena allocation counters).
    pub array_growth_bytes: u64,
}

impl CEKH {
    pub fn new() -> Self {
        let envs = EnvArena::new();
        let conts = ContArena::new();
        let handlers = HandlerArena::new();
        let env = envs.global();
        let cont = conts.halt();

        Self {
            control: Control::Value(JSValue::Unit),
            env,
            cont,
            envs,
            handlers,
            conts,
            objects: Arena::new(),
            strings: StringPool::new(),
            steps_spent: 0,
            heap: crate::heap::HeapMeter::new(),
            array_growth_bytes: 0,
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
            growth_bytes: self.array_growth_bytes,
        }
    }

    fn name_text(&self, name: StrId) -> &str {
        let text = self.strings.get(name);
        debug_assert!(text.is_some(), "identifier names are pinned, never swept");
        text.unwrap_or("?")
    }

    fn name_fault(&self, what: &str, name: StrId) -> JSError {
        JSError::Message(format!("{what} `{}`", self.name_text(name)))
    }

    pub fn fresh_exec_setup(&mut self, ast: &AstArena) {
        let stmts = ast.get_stmt_list(ast.root_start, ast.root_count);
        self.env = self.envs.global();
        if stmts.is_empty() {
            self.control = Control::Value(JSValue::Unit);
            self.cont = self.conts.halt();
            return;
        }

        self.control = Control::Stmt(stmts[0]);
        self.cont = if stmts.len() > 1 {
            self.conts.alloc(Kont::SeqK {
                stmts_start: ast.root_start,
                stmts_idx: 1,
                stmts_count: ast.root_count,
                env: self.env,
                k: self.conts.halt(),
            })
        } else {
            self.conts.halt()
        };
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
            Expr::Empty | Expr::Unit => {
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
                let (scope, name) = (self.name_text(scope), self.name_text(name));
                let value = lookup_path(scope, name).ok_or_else(|| {
                    JSError::Message(format!("unknown path `{scope}::{name}`"))
                })?;
                self.control = Control::Value(value);
            }

            Expr::Unary { op, operand } => {
                self.control = Control::Expr(operand);
                self.cont = self.conts.alloc(Kont::UnaryK { op, k: self.cont });
            }

            Expr::Update {
                name,
                is_pre,
                is_inc,
            } => {
                let Some(old) = self.envs.lookup(self.env, name) else {
                    return Err(self.name_fault("unknown name", name));
                };
                let symbol = if is_inc { "++" } else { "--" };
                if !matches!(old, JSValue::Int(_)) {
                    return Err(JSError::Message(format!(
                        "`{symbol}` takes an i64, got {}",
                        old.kind()
                    )));
                }
                let op = if is_inc { BinaryOp::Add } else { BinaryOp::Sub };
                let new = self.apply_binary(op, old, JSValue::Int(1))?;
                let assigned = self.envs.assign(self.env, name, new);
                debug_assert!(assigned, "lookup found the name, so assign finds it too");
                self.control = Control::Value(if is_pre { new } else { old });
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
                            return Err(JSError::type_error("Invalid assignment target"));
                        }
                    }
                } else {
                    return Err(JSError::InternalError("Invalid assignment target"));
                }
            }

            Expr::Conditional {
                test,
                consequent,
                alternate,
            } => {
                self.control = Control::Expr(test);
                self.cont = self.conts.alloc(Kont::CondK {
                    consequent,
                    alternate,
                    env: self.env,
                    k: self.cont,
                });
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
                self.control = Control::Expr(callee);
                self.cont = self.conts.alloc(Kont::CalleeK {
                    args_start,
                    args_count,
                    env: self.env,
                    k: self.cont,
                });
            }

            Expr::Function {
                name,
                params_start,
                params_count,
                body,
            } => {
                let name = (name != StrId::EMPTY).then_some(name);
                // A named function expression sees its own name, bound in a
                // scope between the function and its surroundings.
                let captured = match name {
                    Some(_) => self.envs.extend(self.env),
                    None => self.env,
                };
                let func_data = FunctionData::new(params_start, params_count, body, captured, name);
                let func_id = self.objects.alloc(Object::closure(func_data));
                let func_val = JSValue::Function(ObjId(func_id.index() as u32));
                if let Some(name) = name {
                    self.envs.define(captured, name, func_val);
                }
                self.control = Control::Value(func_val);
            }

            Expr::Arrow {
                params_start,
                params_count,
                body,
                is_block,
            } => {
                let func_data = if is_block {
                    // Arrow with block body: body is actually a StmtId stored as ExprId
                    // This is a parser quirk - the body ExprId contains a StmtId value
                    FunctionData::arrow_block(params_start, params_count, StmtId(body.0), self.env)
                } else {
                    FunctionData::arrow_expr(params_start, params_count, body, self.env)
                };
                let func_obj = Object::closure(func_data);
                let func_id = self.objects.alloc(func_obj);
                self.control = Control::Value(JSValue::Function(ObjId(func_id.index() as u32)));
            }

            Expr::Block {
                stmts_start,
                stmts_count,
                final_expr,
            } => {
                if stmts_count == 0 {
                    if final_expr.is_none() {
                        self.control = Control::Value(JSValue::Unit);
                    } else {
                        self.control = Control::Expr(final_expr);
                    }
                } else {
                    let stmts = ast.get_stmt_list(stmts_start, stmts_count);
                    self.control = Control::Stmt(stmts[0]);
                    self.cont = self.conts.alloc(Kont::BlockK {
                        stmts_start,
                        stmts_idx: 1,
                        stmts_count,
                        final_expr,
                        env: self.env,
                        k: self.cont,
                    });
                }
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

    fn step_stmt(&mut self, stmt_id: StmtId, ast: &AstArena) -> Result<()> {
        if stmt_id.is_none() {
            self.control = Control::Value(JSValue::Unit);
            return Ok(());
        }

        let stmt = ast
            .get_stmt(stmt_id)
            .ok_or(JSError::InternalError("Invalid statement ID"))?;

        match stmt {
            Stmt::Empty => {
                self.control = Control::Value(JSValue::Unit);
            }

            Stmt::Expr(expr) => {
                self.control = Control::Expr(expr);
                self.cont = self.conts.alloc(Kont::ExprStmtK { k: self.cont });
            }

            Stmt::Let { name, init } => {
                debug_assert!(init.is_some(), "the parser rejects `let` without an initializer");
                self.control = Control::Expr(init);
                self.cont = self.conts.alloc(Kont::LetK {
                    name,
                    env: self.env,
                    k: self.cont,
                });
            }

            Stmt::Const { name, init } => {
                if init.is_some() {
                    self.control = Control::Expr(init);
                    self.cont = self.conts.alloc(Kont::ConstK {
                        name,
                        env: self.env,
                        k: self.cont,
                    });
                } else {
                    return Err(JSError::syntax_error("const requires initializer"));
                }
            }

            Stmt::If {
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

            Stmt::While { test, body } => {
                self.control = Control::Expr(test);
                self.cont = self.conts.alloc(Kont::WhileK {
                    test,
                    body,
                    env: self.env,
                    k: self.cont,
                });
            }

            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                let loop_env = self.envs.extend(self.env);

                // ForTestK evaluates the test itself, so it receives a value it ignores.
                self.control = if init.is_some() {
                    Control::Stmt(init)
                } else {
                    Control::Value(JSValue::Unit)
                };
                self.env = loop_env;
                self.cont = self.conts.alloc(Kont::ForTestK {
                    test,
                    update,
                    body,
                    env: loop_env,
                    k: self.cont,
                });
            }

            Stmt::Block {
                stmts_start,
                stmts_count,
            } => {
                let stmts = ast.get_stmt_list(stmts_start, stmts_count);
                if stmts.is_empty() {
                    self.control = Control::Value(JSValue::Unit);
                } else {
                    let block_env = self.envs.extend(self.env);
                    self.control = Control::Stmt(stmts[0]);
                    self.env = block_env;
                    if stmts.len() > 1 {
                        self.cont = self.conts.alloc(Kont::SeqK {
                            stmts_start,
                            stmts_idx: 1,
                            stmts_count,
                            env: block_env,
                            k: self.cont,
                        });
                    }
                }
            }

            Stmt::Declarations {
                stmts_start,
                stmts_count,
            } => {
                let stmts = ast.get_stmt_list(stmts_start, stmts_count);
                if stmts.is_empty() {
                    self.control = Control::Value(JSValue::Unit);
                } else {
                    self.control = Control::Stmt(stmts[0]);
                    if stmts.len() > 1 {
                        self.cont = self.conts.alloc(Kont::SeqK {
                            stmts_start,
                            stmts_idx: 1,
                            stmts_count,
                            env: self.env,
                            k: self.cont,
                        });
                    }
                }
            }

            Stmt::Return(expr) => {
                if expr.is_some() {
                    self.control = Control::Expr(expr);
                    self.cont = self.conts.alloc(Kont::ReturnExprK { k: self.cont });
                } else {
                    self.control = Control::Returning(JSValue::Unit);
                }
            }

            Stmt::Break => {
                self.handle_break()?;
            }

            Stmt::Continue => {
                self.handle_continue(ast)?;
            }

            Stmt::Function {
                name,
                params_start,
                params_count,
                body,
            } => {
                let func_data =
                    FunctionData::new(params_start, params_count, body, self.env, Some(name));
                let func_obj = Object::closure(func_data);
                let func_id = self.objects.alloc(func_obj);
                let func_val = JSValue::Function(ObjId(func_id.index() as u32));

                self.envs.define(self.env, name, func_val);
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
                self.control = Control::Value(val);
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
                self.control = Control::Value(val);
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
                self.control = Control::Value(val);
                self.cont = k;
            }

            Kont::IfK {
                consequent,
                alternate,
                env,
                k,
            } => {
                self.env = env;
                self.cont = k;
                if condition(val)? {
                    if consequent.is_some() {
                        self.control = Control::Stmt(consequent);
                    } else {
                        self.control = Control::Value(JSValue::Unit);
                    }
                } else if alternate.is_some() {
                    self.control = Control::Stmt(alternate);
                } else {
                    self.control = Control::Value(JSValue::Unit);
                }
            }

            Kont::CondK {
                consequent,
                alternate,
                env,
                k,
            } => {
                self.env = env;
                self.cont = k;
                if condition(val)? {
                    self.control = Control::Expr(consequent);
                } else {
                    self.control = Control::Expr(alternate);
                }
            }

            Kont::WhileK { test, body, env, k } => {
                if condition(val)? {
                    self.control = Control::Stmt(body);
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

            Kont::ForTestK {
                test,
                update,
                body,
                env,
                k,
            } => {
                if test.is_some() {
                    self.control = Control::Expr(test);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ForTestResultK {
                        test,
                        update,
                        body,
                        env,
                        k,
                    });
                } else {
                    self.control = Control::Stmt(body);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ForBodyK {
                        test,
                        update,
                        body,
                        env,
                        k,
                    });
                }
            }

            Kont::ForTestResultK {
                test,
                update,
                body,
                env,
                k,
            } => {
                if condition(val)? {
                    self.control = Control::Stmt(body);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ForBodyK {
                        test,
                        update,
                        body,
                        env,
                        k,
                    });
                } else {
                    self.control = Control::Value(JSValue::Unit);
                    self.cont = k;
                }
            }

            Kont::ForBodyK {
                test,
                update,
                body,
                env,
                k,
            } => {
                if update.is_some() {
                    self.control = Control::Expr(update);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ForUpdateK {
                        test,
                        update,
                        body,
                        env,
                        k,
                    });
                } else {
                    self.control = Control::Value(JSValue::Unit);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ForTestK {
                        test,
                        update,
                        body,
                        env,
                        k,
                    });
                }
            }

            Kont::ForUpdateK {
                test,
                update,
                body,
                env,
                k,
            } => {
                self.control = Control::Value(JSValue::Unit);
                self.env = env;
                self.cont = self.conts.alloc(Kont::ForTestK {
                    test,
                    update,
                    body,
                    env,
                    k,
                });
            }

            Kont::CalleeK {
                args_start,
                args_count,
                env,
                k,
            } => {
                if args_count == 0 {
                    self.call_function(val, Vec::new(), k, ast)?;
                } else {
                    let args = ast.get_expr_list(args_start, args_count);
                    self.control = Control::Expr(args[0]);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::ArgsK {
                        callee: val,
                        done: Vec::with_capacity(args_count as usize),
                        args_start,
                        args_idx: 1,
                        args_count,
                        env,
                        k,
                    });
                }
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
                    self.call_function(callee, done, k, ast)?;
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

            // `return` and expression bodies reach the caller through
            // handle_return, so a value arriving here fell off the end of a
            // block body and is discarded.
            Kont::ReturnK { env, k } => {
                self.env = env;
                self.cont = k;
                self.control = Control::Value(JSValue::Unit);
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
                    self.array_growth_bytes += crate::heap::PER_ENTRY * done.len() as u64;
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

            Kont::LetK { name, env, k } | Kont::ConstK { name, env, k } => {
                self.envs.define(env, name, val);
                self.control = Control::Value(JSValue::Unit);
                self.cont = k;
            }

            Kont::SeqK {
                stmts_start,
                stmts_idx,
                stmts_count,
                env,
                k,
            } => {
                let stmts = ast.get_stmt_list(stmts_start, stmts_count);
                if stmts_idx >= stmts_count {
                    self.control = Control::Value(val);
                    self.cont = k;
                } else {
                    self.control = Control::Stmt(stmts[stmts_idx as usize]);
                    self.env = env;
                    if stmts_idx + 1 < stmts_count {
                        self.cont = self.conts.alloc(Kont::SeqK {
                            stmts_start,
                            stmts_idx: stmts_idx + 1,
                            stmts_count,
                            env,
                            k,
                        });
                    } else {
                        self.cont = k;
                    }
                }
            }

            Kont::ExprStmtK { k } => {
                self.control = Control::Value(val);
                self.cont = k;
            }

            Kont::BlockK {
                stmts_start,
                stmts_idx,
                stmts_count,
                final_expr,
                env,
                k,
            } => {
                if stmts_idx < stmts_count {
                    let stmts = ast.get_stmt_list(stmts_start, stmts_count);
                    self.control = Control::Stmt(stmts[stmts_idx as usize]);
                    self.env = env;
                    self.cont = self.conts.alloc(Kont::BlockK {
                        stmts_start,
                        stmts_idx: stmts_idx + 1,
                        stmts_count,
                        final_expr,
                        env,
                        k,
                    });
                } else {
                    self.env = env;
                    if final_expr.is_none() {
                        self.control = Control::Value(JSValue::Unit);
                        self.cont = k;
                    } else {
                        self.control = Control::Expr(final_expr);
                        self.cont = k;
                    }
                }
            }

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

    fn handle_break(&mut self) -> Result<()> {
        let mut k = self.cont;
        loop {
            if let Some(kont) = self.conts.get(k).cloned() {
                match kont {
                    Kont::Halt => {
                        return Err(JSError::syntax_error("break outside loop"));
                    }
                    Kont::WhileK { k: outer, .. }
                    | Kont::WhileBodyK { k: outer, .. }
                    | Kont::ForTestK { k: outer, .. }
                    | Kont::ForTestResultK { k: outer, .. }
                    | Kont::ForBodyK { k: outer, .. }
                    | Kont::ForUpdateK { k: outer, .. } => {
                        self.control = Control::Value(JSValue::Unit);
                        self.cont = outer;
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
            } else {
                break;
            }
        }

        Err(JSError::syntax_error("break outside loop"))
    }

    fn handle_continue(&mut self, _ast: &AstArena) -> Result<()> {
        let mut k = self.cont;
        loop {
            if let Some(kont) = self.conts.get(k).cloned() {
                match kont {
                    Kont::Halt => {
                        return Err(JSError::syntax_error("continue outside loop"));
                    }
                    Kont::WhileK {
                        test,
                        body,
                        env,
                        k: outer,
                    }
                    | Kont::WhileBodyK {
                        test,
                        body,
                        env,
                        k: outer,
                    } => {
                        self.control = Control::Expr(test);
                        self.env = env;
                        self.cont = self.conts.alloc(Kont::WhileK {
                            test,
                            body,
                            env,
                            k: outer,
                        });
                        return Ok(());
                    }
                    Kont::ForTestK {
                        test,
                        update,
                        body,
                        env,
                        k: outer,
                    }
                    | Kont::ForTestResultK {
                        test,
                        update,
                        body,
                        env,
                        k: outer,
                    }
                    | Kont::ForBodyK {
                        test,
                        update,
                        body,
                        env,
                        k: outer,
                    }
                    | Kont::ForUpdateK {
                        test,
                        update,
                        body,
                        env,
                        k: outer,
                    } => {
                        if update.is_some() {
                            self.control = Control::Expr(update);
                            self.env = env;
                            self.cont = self.conts.alloc(Kont::ForUpdateK {
                                test,
                                update,
                                body,
                                env,
                                k: outer,
                            });
                        } else {
                            self.control = Control::Value(JSValue::Unit);
                            self.env = env;
                            self.cont = self.conts.alloc(Kont::ForTestK {
                                test,
                                update,
                                body,
                                env,
                                k: outer,
                            });
                        }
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
            } else {
                break;
            }
        }

        Err(JSError::syntax_error("continue outside loop"))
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

                if let Some(expr_body) = func_data.expr_body {
                    self.control = Control::Expr(expr_body);
                    let inner_k = self.cont;
                    self.cont = self.conts.alloc(Kont::ReturnExprK { k: inner_k });
                } else if func_data.body.is_some() {
                    self.control = Control::Stmt(func_data.body);
                } else {
                    self.control = Control::Value(JSValue::Unit);
                }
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
                JSValue::Int(n) => n
                    .checked_neg()
                    .map(JSValue::Int)
                    .ok_or_else(|| JSError::Message(format!("i64 overflow in -({n})"))),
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
            BinaryOp::Pow => match (left, right) {
                (JSValue::Float(l), JSValue::Float(r)) => Ok(JSValue::Float(l.powf(r))),
                _ => Err(JSError::Message(format!(
                    "`**` takes two f64, got {} and {}",
                    left.kind(),
                    right.kind()
                ))),
            },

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

    /// `==` and `!=`. Values of different kinds fault instead of comparing
    /// unequal, and so do tuples of different lengths. Match patterns use
    /// `strict_equals`, which does not fault.
    fn equals(&self, left: JSValue, right: JSValue) -> Result<bool> {
        let mut equal = true;
        // A program can nest tuples deeper than the native stack allows.
        let mut pairs = vec![(left, right)];
        while let Some((left, right)) = pairs.pop() {
            if left.kind() != right.kind() {
                return Err(compare_fault(left, right));
            }
            if let (JSValue::Tuple(l), JSValue::Tuple(r)) = (left, right) {
                let (l, r) = (self.tuple_elements(l)?, self.tuple_elements(r)?);
                if l.len() != r.len() {
                    return Err(JSError::Message(format!(
                        "cannot compare a tuple of {} with a tuple of {}",
                        l.len(),
                        r.len()
                    )));
                }
                pairs.extend(l.iter().copied().zip(r.iter().copied()).rev());
            } else {
                equal &= self.strict_equals(left, right);
            }
        }
        Ok(equal)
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

    fn get_property(&self, obj: JSValue, property: StrId) -> Result<JSValue> {
        let obj_id = match obj {
            JSValue::Object(id) | JSValue::Array(id) | JSValue::Function(id) => id,
            JSValue::String(text) if self.is_length(property) => {
                let text = self
                    .strings
                    .get(text)
                    .ok_or(JSError::InternalError("dangling string id"))?;
                return length_value(text.chars().count());
            }
            _ => return Err(self.property_fault(obj, property)),
        };

        let object = self
            .objects
            .get(obj_id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid object"))?;

        if let ObjectKind::Array(ref data) = object.kind {
            debug_assert!(
                object.properties.is_empty(),
                "set_property refuses named writes on arrays"
            );
            if self.is_length(property) {
                return length_value(data.elements.len());
            }
            return Err(self.property_fault(obj, property));
        }

        object
            .get(property)
            .ok_or_else(|| self.property_fault(obj, property))
    }

    fn is_length(&self, property: StrId) -> bool {
        self.strings.get(property) == Some("length")
    }

    fn property_fault(&self, obj: JSValue, property: StrId) -> JSError {
        self.name_fault(&format!("{} has no property", obj.kind()), property)
    }

    fn set_property(&mut self, obj: JSValue, property: StrId, value: JSValue) -> Result<()> {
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
        let arr = self
            .objects
            .get(arr_id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid object"))?;
        let ObjectKind::Array(data) = &arr.kind else {
            return Err(JSError::InternalError("array value without array data"));
        };
        let len = data.elements.len();
        Ok(data.elements[array_slot(key, len, len)?])
    }

    fn set_index(&mut self, obj: JSValue, key: JSValue, value: JSValue) -> Result<()> {
        let arr_id = match obj {
            JSValue::Array(id) => id,
            JSValue::Object(_) | JSValue::Function(_) => {
                return self.set_property(obj, object_key(key)?, value);
            }
            _ => return Err(index_fault(obj)),
        };
        let arr = self
            .objects
            .get_mut(arr_id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid object"))?;
        let ObjectKind::Array(data) = &mut arr.kind else {
            return Err(JSError::InternalError("array value without array data"));
        };
        let len = data.elements.len();
        let slot = array_slot(key, len, len + 1)?;
        if slot == len {
            data.elements.push(value);
            self.array_growth_bytes += crate::heap::PER_ENTRY;
        } else {
            data.elements[slot] = value;
        }
        Ok(())
    }

    pub fn to_string(&self, val: JSValue) -> String {
        match val {
            JSValue::Unit => "()".to_string(),
            JSValue::Bool(true) => "true".to_string(),
            JSValue::Bool(false) => "false".to_string(),
            JSValue::Int(n) => n.to_string(),
            JSValue::Float(f) => float_text(f),
            JSValue::String(str_id) => self.strings.get(str_id).unwrap_or("").to_string(),
            JSValue::Object(_) => "[object Object]".to_string(),
            JSValue::Array(_) => "[object Array]".to_string(),
            JSValue::Tuple(_) => "[object Tuple]".to_string(),
            JSValue::Function(_) | JSValue::Native(_) => "[object Function]".to_string(),
            JSValue::Continuation(..) => "[cont Continuation]".to_string(),
            JSValue::Handler(_) => "[handler Handler]".to_string(),
        }
    }

    fn strict_equals(&self, a: JSValue, b: JSValue) -> bool {
        debug_assert!(
            !matches!((a, b), (JSValue::Tuple(_), JSValue::Tuple(_))),
            "`equals` walks tuples, and no pattern literal is a tuple"
        );
        match (a, b) {
            (JSValue::Unit, JSValue::Unit) => true,
            (JSValue::Bool(a), JSValue::Bool(b)) => a == b,
            (JSValue::Int(a), JSValue::Int(b)) => a == b,
            (JSValue::Float(a), JSValue::Float(b)) => a == b,
            (JSValue::String(a), JSValue::String(b)) => a == b,
            (JSValue::Object(a), JSValue::Object(b)) => a == b,
            (JSValue::Array(a), JSValue::Array(b)) => a == b,
            (JSValue::Function(a), JSValue::Function(b)) => a == b,
            (JSValue::Native(a), JSValue::Native(b)) => a == b,
            (JSValue::Continuation(a, ..), JSValue::Continuation(b, ..)) => a == b,
            (JSValue::Handler(a), JSValue::Handler(b)) => a == b,
            _ => false,
        }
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

        Err(JSError::Message(format!(
            "no match arm matched {}",
            val.kind()
        )))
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
                if self.strict_equals(val, lit_val) {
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
            Kont::CondK {
                consequent,
                alternate,
                env,
                ..
            } => Kont::CondK {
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
            Kont::ForTestK {
                test,
                update,
                body,
                env,
                ..
            } => Kont::ForTestK {
                test,
                update,
                body,
                env,
                k: new_k,
            },
            Kont::ForTestResultK {
                test,
                update,
                body,
                env,
                ..
            } => Kont::ForTestResultK {
                test,
                update,
                body,
                env,
                k: new_k,
            },
            Kont::ForBodyK {
                test,
                update,
                body,
                env,
                ..
            } => Kont::ForBodyK {
                test,
                update,
                body,
                env,
                k: new_k,
            },
            Kont::ForUpdateK {
                test,
                update,
                body,
                env,
                ..
            } => Kont::ForUpdateK {
                test,
                update,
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
            Kont::LetK { name, env, .. } => Kont::LetK {
                name,
                env,
                k: new_k,
            },
            Kont::ConstK { name, env, .. } => Kont::ConstK {
                name,
                env,
                k: new_k,
            },
            Kont::SeqK {
                stmts_start,
                stmts_idx,
                stmts_count,
                env,
                ..
            } => Kont::SeqK {
                stmts_start,
                stmts_idx,
                stmts_count,
                env,
                k: new_k,
            },
            Kont::ExprStmtK { .. } => Kont::ExprStmtK { k: new_k },
            Kont::BlockK {
                stmts_start,
                stmts_idx,
                stmts_count,
                final_expr,
                env,
                ..
            } => Kont::BlockK {
                stmts_start,
                stmts_idx,
                stmts_count,
                final_expr,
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

/// The test of `if`, `while`, `for`, and `? :`.
fn condition(val: JSValue) -> Result<bool> {
    match val {
        JSValue::Bool(b) => Ok(b),
        _ => Err(JSError::Message(format!(
            "condition must be a boolean, got {}",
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
        Err(JSError::Message(format!(
            "{} does not fit i64",
            float_text(f)
        )))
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
            let fault = if divides && r == 0 {
                "division by zero"
            } else {
                "i64 overflow"
            };
            JSError::Message(format!("{fault} in {l} {} {r}", op.symbol()))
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

/// The array slot that `key` names, if it lies in `0..limit`. Reads pass the
/// length as the limit. Writes pass the length plus one, so writing at the
/// length appends and there are no holes.
fn array_slot(key: JSValue, len: usize, limit: usize) -> Result<usize> {
    let JSValue::Int(index) = key else {
        return Err(JSError::Message(format!(
            "array index must be an i64, got {}",
            key.kind()
        )));
    };
    usize::try_from(index)
        .ok()
        .filter(|slot| *slot < limit)
        .ok_or_else(|| {
            JSError::Message(format!(
                "index {index} is out of range for an array of length {len}"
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
        let (arena, strings) = parser.parse_program().unwrap();
        rt.interpreter.strings = strings;
        rt.interpreter.fresh_exec_setup(&arena);
        (rt.interpreter, arena)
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
        let (mut interp, ast) = setup("while (true) { let x = 1; }");
        let out = interp.run(&ast, 500).unwrap();
        assert!(matches!(out, Outcome::Preempted));
        assert_eq!(interp.steps_spent, 500);
    }

    #[test]
    fn spent_is_deterministic_across_identical_runs() {
        let (mut a, ast_a) = setup("let x = 0; while (x < 10) { x = x + 1; }");
        let (mut b, ast_b) = setup("let x = 0; while (x < 10) { x = x + 1; }");
        a.run(&ast_a, 1_000_000).unwrap();
        b.run(&ast_b, 1_000_000).unwrap();
        assert_eq!(a.steps_spent, b.steps_spent);
    }
}
