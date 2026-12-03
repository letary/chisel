//! The real names of a bundle's functions: what a stack should call each one, collected from the
//! modules as they were written, before the linker renames a binding that clashes and the
//! mangler renames everything. A back end that compiles the final tree ([`crate::Tree`]) shows
//! them in a stack in place of the names the tree has (`at Player.update (…)` for what runs as
//! `t`).
//!
//! A function is known by where its node starts (`span.lo` of a `Function`, an `ArrowExpr` or a
//! `Constructor`): the minifier keeps a node's span when it renames, moves or rewrites it, and the
//! spans are the parse's, one source map for the whole bundle, so no two functions share one. A
//! function the minifier made, or merged into another, has none and is shown by its own name.
//!
//! The rules, kept simple:
//! - a function declaration or a named function expression: its name;
//! - a class's members: `Class.method`, `Class.#method`, `get Class.x`, `set Class.x`,
//!   `Class.constructor`, static ones alike, and a field whose value is a function `Class.field`;
//!   a class without a name of its own takes its variable's (`const A = class {}`);
//! - a function or arrow that is a variable's value at its declaration, or assigned to a name or
//!   a property: that name (`f`, `x` for `a.x = () => {}`), `Class.x` for `this.x = …` in a
//!   class's constructor or method (where TypeScript puts a field's initialiser);
//! - an object literal's method, getter, setter or function-valued property: its key, after the
//!   variable's name when the literal is a variable's value (`device.language`, `get device.x`);
//! - anything else: nothing.

use std::collections::HashMap;

use swc_core::common::BytePos;
use swc_core::ecma::ast::*;
use swc_core::ecma::visit::{Visit, VisitWith};

/// The real names of the functions of `modules`, by where each function's node starts.
pub fn collect<'a>(modules: impl IntoIterator<Item = &'a Module>) -> HashMap<BytePos, String> {
    let mut c = Collect { names: HashMap::new(), class: Vec::new(), object: Vec::new(), this_class: None, pending_class: None, pending_object: None };
    for m in modules {
        m.visit_with(&mut c);
    }
    c.names
}

struct Collect {
    names: HashMap<BytePos, String>,
    /// The names of the classes whose bodies are being visited, innermost last.
    class: Vec<String>,
    /// The names of the object literals being visited (the variable each is the value of), the
    /// innermost last.
    object: Vec<Option<String>>,
    /// The class whose instance `this` is where the visit is: in its constructor's and methods'
    /// bodies (and their arrows), not in a function of their own.
    this_class: Option<String>,
    /// The name the next class expression takes when it has none (its variable's).
    pending_class: Option<String>,
    /// The name the next object literal is known by (its variable's).
    pending_object: Option<String>,
}

/// A key as a stack shows it: an identifier or a string as it is, a number as its digits, a
/// computed key as nothing.
fn key_text(key: &PropName) -> Option<String> {
    match key {
        PropName::Ident(i) => Some(i.sym.to_string()),
        PropName::Str(s) => s.value.as_str().map(str::to_string),
        PropName::Num(n) => Some(n.value.to_string()),
        PropName::BigInt(b) => Some(b.value.to_string()),
        PropName::Computed(_) => None,
    }
}

fn unparen(mut e: &Expr) -> &Expr {
    while let Expr::Paren(p) = e {
        e = &p.expr;
    }
    e
}

impl Collect {
    /// The function whose node starts at `lo` is `name`, unless it was named already.
    fn name(&mut self, lo: BytePos, name: String) {
        if !lo.is_dummy() {
            self.names.entry(lo).or_insert(name);
        }
    }

    /// `e` is the value given the name `name` (a variable's, an assignment's, a key's): a function
    /// or an arrow without a name of its own is called that.
    fn value(&mut self, e: &Expr, name: &str) {
        match unparen(e) {
            Expr::Fn(f) if f.ident.is_none() => self.name(f.function.span.lo, name.to_string()),
            Expr::Arrow(a) => self.name(a.span.lo, name.to_string()),
            Expr::Class(c) if c.ident.is_none() => self.pending_class = Some(name.to_string()),
            Expr::Object(_) => self.pending_object = Some(name.to_string()),
            _ => {}
        }
    }

    /// A member of the class being visited: `Class.<what>`, or `<what>` outside a named one.
    fn member(&self, what: &str) -> String {
        match self.class.last() {
            Some(c) if !c.is_empty() => format!("{c}.{what}"),
            _ => what.to_string(),
        }
    }

    /// A property of the object literal being visited: `<object>.<key>` when it is a variable's.
    fn property(&self, key: &str) -> String {
        match self.object.last() {
            Some(Some(o)) => format!("{o}.{key}"),
            _ => key.to_string(),
        }
    }

    fn class(&mut self, name: String, class: &Class) {
        self.class.push(name);
        // Not the class's members' values: a nested object or class starts afresh.
        self.pending_object = None;
        class.visit_with(self);
        self.class.pop();
    }

    /// The body of a class member (`this` is an instance of the class): what is in it is no
    /// class's member nor literal's property, and `this.x = …` names a function `Class.x`.
    fn member_body(&mut self, visit: impl FnOnce(&mut Self)) {
        let this = self.class.last().cloned();
        let saved = (std::mem::take(&mut self.class), std::mem::take(&mut self.object), std::mem::replace(&mut self.this_class, this));
        visit(self);
        (self.class, self.object, self.this_class) = saved;
    }
}

impl Visit for Collect {
    fn visit_fn_decl(&mut self, d: &FnDecl) {
        self.name(d.function.span.lo, d.ident.sym.to_string());
        d.visit_children_with(self);
    }

    fn visit_fn_expr(&mut self, f: &FnExpr) {
        if let Some(id) = &f.ident {
            self.name(f.function.span.lo, id.sym.to_string());
        }
        f.visit_children_with(self);
    }

    fn visit_var_declarator(&mut self, d: &VarDeclarator) {
        if let (Pat::Ident(id), Some(init)) = (&d.name, &d.init) {
            self.value(init, &id.sym);
        }
        d.visit_children_with(self);
    }

    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        let name = match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(id)) => Some(id.sym.to_string()),
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => {
                let key = match &m.prop {
                    MemberProp::Ident(i) => Some(i.sym.to_string()),
                    MemberProp::PrivateName(p) => Some(format!("#{}", p.name)),
                    MemberProp::Computed(_) => None,
                };
                match (&*m.obj, &self.this_class) {
                    (Expr::This(_), Some(c)) if !c.is_empty() => key.map(|k| format!("{c}.{k}")),
                    _ => key,
                }
            }
            _ => None,
        };
        if let Some(name) = name {
            self.value(&a.right, &name);
        }
        a.visit_children_with(self);
    }

    fn visit_class_decl(&mut self, d: &ClassDecl) {
        self.class(d.ident.sym.to_string(), &d.class);
    }

    fn visit_class_expr(&mut self, c: &ClassExpr) {
        let pending = self.pending_class.take();
        let name = c.ident.as_ref().map(|i| i.sym.to_string()).or(pending).unwrap_or_default();
        self.class(name, &c.class);
    }

    fn visit_class_method(&mut self, m: &ClassMethod) {
        if let Some(key) = key_text(&m.key) {
            let name = match m.kind {
                MethodKind::Method => self.member(&key),
                MethodKind::Getter => format!("get {}", self.member(&key)),
                MethodKind::Setter => format!("set {}", self.member(&key)),
            };
            self.name(m.function.span.lo, name);
        }
        m.key.visit_with(self);
        self.member_body(|c| m.function.visit_children_with(c));
    }

    fn visit_private_method(&mut self, m: &PrivateMethod) {
        let key = format!("#{}", m.key.name);
        let name = match m.kind {
            MethodKind::Method => self.member(&key),
            MethodKind::Getter => format!("get {}", self.member(&key)),
            MethodKind::Setter => format!("set {}", self.member(&key)),
        };
        self.name(m.function.span.lo, name);
        self.member_body(|c| m.function.visit_children_with(c));
    }

    fn visit_constructor(&mut self, c: &Constructor) {
        let name = self.member("constructor");
        self.name(c.span.lo, name);
        self.member_body(|v| c.visit_children_with(v));
    }

    fn visit_class_prop(&mut self, p: &ClassProp) {
        if let (Some(key), Some(v)) = (key_text(&p.key), &p.value) {
            let name = self.member(&key);
            self.value(v, &name);
        }
        p.visit_children_with(self);
    }

    fn visit_private_prop(&mut self, p: &PrivateProp) {
        if let Some(v) = &p.value {
            let name = self.member(&format!("#{}", p.key.name));
            self.value(v, &name);
        }
        p.visit_children_with(self);
    }

    fn visit_object_lit(&mut self, o: &ObjectLit) {
        let name = self.pending_object.take();
        self.object.push(name);
        o.visit_children_with(self);
        self.object.pop();
    }

    fn visit_method_prop(&mut self, m: &MethodProp) {
        if let Some(key) = key_text(&m.key) {
            let name = self.property(&key);
            self.name(m.function.span.lo, name);
        }
        // A method's body is no literal's property.
        self.object.push(None);
        m.visit_children_with(self);
        self.object.pop();
    }

    fn visit_getter_prop(&mut self, g: &GetterProp) {
        if let Some(key) = key_text(&g.key) {
            let name = format!("get {}", self.property(&key));
            self.name(g.function.span.lo, name);
        }
        self.object.push(None);
        g.visit_children_with(self);
        self.object.pop();
    }

    fn visit_setter_prop(&mut self, s: &SetterProp) {
        if let Some(key) = key_text(&s.key) {
            let name = format!("set {}", self.property(&key));
            self.name(s.function.span.lo, name);
        }
        self.object.push(None);
        s.visit_children_with(self);
        self.object.pop();
    }

    fn visit_key_value_prop(&mut self, kv: &KeyValueProp) {
        if let Some(key) = key_text(&kv.key) {
            let name = self.property(&key);
            self.value(&kv.value, &name);
        }
        self.object.push(None);
        kv.visit_children_with(self);
        self.object.pop();
    }

    fn visit_function(&mut self, f: &Function) {
        // A function's body is no class's or literal's, and its `this` its own.
        let saved = (std::mem::take(&mut self.class), std::mem::take(&mut self.object), self.this_class.take());
        f.visit_children_with(self);
        (self.class, self.object, self.this_class) = saved;
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        // An arrow's `this` is the one around it.
        let (class, object) = (std::mem::take(&mut self.class), std::mem::take(&mut self.object));
        a.visit_children_with(self);
        (self.class, self.object) = (class, object);
    }
}
