//! Recursive-descent parser. Stops at the first syntax error in a file.

use crate::ast::*;
use crate::lexer::{Kw, Tok, Token};
use crate::span::{Diagnostic, Span};

type PResult<T> = Result<T, Diagnostic>;

pub struct Parser<'a> {
    toks: &'a [Token],
    at: usize,
    next_id: &'a mut u32,
    /// Inside `if`/`while`/`for`/`match` headers, `Name {` starts the body, not a record.
    no_struct: bool,
    /// Approximate depth of the tree being built; bounded so hostile input cannot exhaust the stack.
    depth: u32,
}

/// Deepest nesting of expressions, blocks, types and patterns a source file may use.
pub const MAX_DEPTH: u32 = 128;

pub fn parse_module(toks: &[Token], next_id: &mut u32) -> PResult<Module> {
    let mut p = Parser {
        toks,
        at: 0,
        next_id,
        no_struct: false,
        depth: 0,
    };
    p.module()
}

impl<'a> Parser<'a> {
    // ---- token helpers ----

    fn peek(&self) -> &Tok {
        &self.toks[self.at].tok
    }

    fn span(&self) -> Span {
        self.toks[self.at].span
    }

    fn prev_span(&self) -> Span {
        self.toks[self.at.saturating_sub(1)].span
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.at].clone();
        if self.at < self.toks.len() - 1 {
            self.at += 1;
        }
        t
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }

    fn is_kw(&self, kw: Kw) -> bool {
        matches!(self.peek(), Tok::Kw(k) if *k == kw)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: Kw) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn describe(tok: &Tok) -> String {
        match tok {
            Tok::Ident(s) => format!("name `{s}`"),
            Tok::Int(v) => format!("number {v}"),
            Tok::Float(v) => format!("number {v}"),
            Tok::Str(_) => "a string".into(),
            Tok::Kw(k) => format!("`{}`", format!("{k:?}").to_lowercase()),
            Tok::Op(o) => format!("`{o}`"),
            Tok::Newline => "end of line".into(),
            Tok::Eof => "end of file".into(),
        }
    }

    fn error<T>(&self, expected: &str) -> PResult<T> {
        Err(Diagnostic::new(
            "syntax.expected",
            self.span(),
            format!("expected {expected}, found {}", Self::describe(self.peek())),
        ))
    }

    fn expect_op(&mut self, op: &str) -> PResult<Span> {
        if self.is_op(op) {
            Ok(self.bump().span)
        } else {
            self.error(&format!("`{op}`"))
        }
    }

    fn expect_kw(&mut self, kw: Kw, text: &str) -> PResult<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            self.error(&format!("`{text}`"))
        }
    }

    fn ident(&mut self) -> PResult<Name> {
        match self.peek().clone() {
            Tok::Ident(text) => {
                let span = self.bump().span;
                Ok(Name { text, span })
            }
            _ => self.error("a name"),
        }
    }

    fn skip_nl(&mut self) {
        while matches!(self.peek(), Tok::Newline) || self.is_op(";") {
            self.bump();
        }
    }

    /// Separator between list elements: a comma and/or line breaks.
    fn list_sep(&mut self, close: &str) -> PResult<bool> {
        let mut seen = false;
        loop {
            if matches!(self.peek(), Tok::Newline) || self.is_op(",") {
                self.bump();
                seen = true;
            } else {
                break;
            }
        }
        if self.is_op(close) {
            return Ok(false);
        }
        if !seen {
            return self.error(&format!("`,` or `{close}`"));
        }
        Ok(true)
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Diagnostic::new(
                "syntax.depth",
                self.span(),
                format!("nesting is deeper than {MAX_DEPTH} levels"),
            ));
        }
        Ok(())
    }

    fn new_id(&mut self) -> ExprId {
        let id = ExprId(*self.next_id);
        *self.next_id += 1;
        id
    }

    fn expr_node(&mut self, kind: ExprKind, span: Span) -> Expr {
        Expr {
            id: self.new_id(),
            kind,
            span,
        }
    }

    // ---- module level ----

    fn module(&mut self) -> PResult<Module> {
        let mut imports = Vec::new();
        let mut items = Vec::new();
        self.skip_nl();
        while self.is_kw(Kw::Import) {
            imports.push(self.import()?);
            self.end_of_decl()?;
        }
        while !matches!(self.peek(), Tok::Eof) {
            if self.is_kw(Kw::Import) {
                return Err(Diagnostic::new(
                    "syntax.import",
                    self.span(),
                    "imports must come before declarations",
                ));
            }
            items.push(self.item()?);
            self.end_of_decl()?;
        }
        Ok(Module { imports, items })
    }

    fn end_of_decl(&mut self) -> PResult<()> {
        if matches!(self.peek(), Tok::Eof) {
            return Ok(());
        }
        if !matches!(self.peek(), Tok::Newline) && !self.is_op(";") {
            return self.error("a line break after the declaration");
        }
        self.skip_nl();
        Ok(())
    }

    fn import(&mut self) -> PResult<Import> {
        let start = self.bump().span;
        let path = match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                s
            }
            _ => return self.error("an import path string"),
        };
        let alias = if self.eat_kw(Kw::As) {
            self.ident()?
        } else {
            let stem = path
                .rsplit('/')
                .next()
                .unwrap_or(&path)
                .trim_end_matches(".pxl")
                .to_string();
            let ok = stem
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !ok {
                return Err(Diagnostic::new(
                    "syntax.import",
                    self.prev_span(),
                    "add `as name`; the file name is not an identifier",
                ));
            }
            Name {
                text: stem,
                span: self.prev_span(),
            }
        };
        Ok(Import {
            path,
            alias,
            span: start.to(self.prev_span()),
        })
    }

    fn item(&mut self) -> PResult<Item> {
        let start = self.span();
        let export = self.eat_kw(Kw::Export);
        let kind = match self.peek() {
            Tok::Kw(Kw::Const) => ItemKind::Const(self.const_decl()?),
            Tok::Kw(Kw::Fn) => ItemKind::Fn(self.fn_decl()?),
            Tok::Kw(Kw::Record) => ItemKind::Record(self.record_decl()?),
            Tok::Kw(Kw::Enum) => ItemKind::Enum(self.enum_decl()?),
            Tok::Kw(Kw::Flow) => ItemKind::Flow(self.flow_decl()?),
            Tok::Kw(Kw::View) => ItemKind::View(self.view_decl()?),
            _ => return self.error("`const`, `fn`, `record`, `enum`, `flow` or `view`"),
        };
        Ok(Item {
            export,
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn generics(&mut self) -> PResult<Vec<Generic>> {
        let mut out = Vec::new();
        if !self.eat_op("[") {
            return Ok(out);
        }
        loop {
            let name = self.ident()?;
            let bound = if self.eat_op(":") {
                let b = self.ident()?;
                Some(match b.text.as_str() {
                    "Eq" => Bound::Eq,
                    "Ord" => Bound::Ord,
                    "Num" => Bound::Num,
                    _ => {
                        return Err(Diagnostic::new(
                            "syntax.bound",
                            b.span,
                            "bounds are Eq, Ord or Num",
                        ))
                    }
                })
            } else {
                None
            };
            out.push(Generic { name, bound });
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op("]")?;
        Ok(out)
    }

    fn params(&mut self) -> PResult<Vec<Param>> {
        self.expect_op("(")?;
        let mut out = Vec::new();
        while !self.is_op(")") {
            let name = self.ident()?;
            self.expect_op(":")?;
            let ty = self.ty()?;
            out.push(Param { name, ty });
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")")?;
        Ok(out)
    }

    fn body(&mut self) -> PResult<Body> {
        if self.eat_op("=") {
            self.skip_nl();
            Ok(Body::Expr(self.expr()?))
        } else if self.is_op("{") {
            Ok(Body::Block(self.block()?))
        } else {
            self.error("`{` or `=`")
        }
    }

    fn const_decl(&mut self) -> PResult<ConstDecl> {
        self.bump();
        let name = self.ident()?;
        let ty = if self.eat_op(":") {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect_op("=")?;
        self.skip_nl();
        let value = self.expr()?;
        Ok(ConstDecl { name, ty, value })
    }

    fn fn_decl(&mut self) -> PResult<FnDecl> {
        self.bump();
        let name = self.ident()?;
        let generics = self.generics()?;
        let params = self.params()?;
        let ret = if self.eat_op("->") {
            Some(self.ty()?)
        } else {
            None
        };
        let body = self.body()?;
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            body,
        })
    }

    fn record_decl(&mut self) -> PResult<RecordDecl> {
        self.bump();
        let name = self.ident()?;
        let generics = self.generics()?;
        self.expect_op("{")?;
        self.skip_nl();
        let mut fields = Vec::new();
        while !self.is_op("}") {
            let fname = self.ident()?;
            self.expect_op(":")?;
            let ty = self.ty()?;
            let default = if self.eat_op("=") {
                Some(self.expr()?)
            } else {
                None
            };
            fields.push(Field {
                name: fname,
                ty,
                default,
            });
            if !self.list_sep("}")? {
                break;
            }
        }
        self.expect_op("}")?;
        Ok(RecordDecl {
            name,
            generics,
            fields,
        })
    }

    fn enum_decl(&mut self) -> PResult<EnumDecl> {
        self.bump();
        let name = self.ident()?;
        let generics = self.generics()?;
        self.expect_op("{")?;
        self.skip_nl();
        let mut variants = Vec::new();
        while !self.is_op("}") {
            let vname = self.ident()?;
            let fields = if self.is_op("(") {
                self.params()?
            } else {
                Vec::new()
            };
            variants.push(Variant {
                name: vname,
                fields,
            });
            if !self.list_sep("}")? {
                break;
            }
        }
        self.expect_op("}")?;
        Ok(EnumDecl {
            name,
            generics,
            variants,
        })
    }

    fn flow_decl(&mut self) -> PResult<FlowDecl> {
        self.bump();
        let name = self.ident()?;
        let step = self.params()?;
        let output = if self.eat_op("->") {
            Some(self.ty()?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(FlowDecl {
            name,
            step,
            output,
            body,
        })
    }

    fn view_decl(&mut self) -> PResult<ViewDecl> {
        self.bump();
        let name = self.ident()?;
        let params = self.params()?;
        self.expect_op("->")?;
        let ret = self.ty()?;
        let body = self.body()?;
        Ok(ViewDecl {
            name,
            params,
            ret,
            body,
        })
    }

    // ---- types ----

    fn ty(&mut self) -> PResult<TypeExpr> {
        self.enter()?;
        let r = self.ty_inner();
        self.depth -= 1;
        r
    }

    fn ty_inner(&mut self) -> PResult<TypeExpr> {
        let start = self.span();
        let kind = if self.eat_op("[") {
            let inner = self.ty()?;
            self.expect_op("]")?;
            TypeKind::Array(Box::new(inner))
        } else if self.eat_kw(Kw::Map) {
            self.expect_op("[")?;
            let k = self.ty()?;
            self.expect_op(",")?;
            let v = self.ty()?;
            self.expect_op("]")?;
            TypeKind::Map(Box::new(k), Box::new(v))
        } else if self.eat_kw(Kw::Fn) {
            self.expect_op("(")?;
            let mut args = Vec::new();
            while !self.is_op(")") {
                args.push(self.ty()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
            let ret = if self.eat_op("->") {
                Some(Box::new(self.ty()?))
            } else {
                None
            };
            TypeKind::Fn(args, ret)
        } else {
            let mut path = vec![self.ident()?];
            while self.is_op(".") {
                self.bump();
                path.push(self.ident()?);
            }
            let args = self.type_args_list()?;
            TypeKind::Path(path, args)
        };
        Ok(TypeExpr {
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn type_args_list(&mut self) -> PResult<Vec<TypeExpr>> {
        let mut args = Vec::new();
        if self.eat_op("[") {
            loop {
                args.push(self.ty()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op("]")?;
        }
        Ok(args)
    }

    // ---- statements ----

    fn block(&mut self) -> PResult<Block> {
        self.enter()?;
        let r = self.block_inner();
        self.depth -= 1;
        r
    }

    fn block_inner(&mut self) -> PResult<Block> {
        let start = self.expect_op("{")?;
        let saved = std::mem::replace(&mut self.no_struct, false);
        let mut stmts = Vec::new();
        self.skip_nl();
        while !self.is_op("}") {
            stmts.push(self.stmt()?);
            if !self.is_op("}") {
                if !matches!(self.peek(), Tok::Newline) && !self.is_op(";") {
                    return self.error("a line break or `;` after the statement");
                }
                self.skip_nl();
            }
        }
        let end = self.expect_op("}")?;
        self.no_struct = saved;
        Ok(Block {
            stmts,
            span: start.to(end),
        })
    }

    fn header_expr(&mut self) -> PResult<Expr> {
        let saved = std::mem::replace(&mut self.no_struct, true);
        let e = self.expr();
        self.no_struct = saved;
        e
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Kw(Kw::Let) | Tok::Kw(Kw::Var) => {
                let mutable = self.is_kw(Kw::Var);
                self.bump();
                let name = self.ident()?;
                let ty = if self.eat_op(":") {
                    Some(self.ty()?)
                } else {
                    None
                };
                self.expect_op("=")?;
                self.skip_nl();
                StmtKind::Let {
                    mutable,
                    name,
                    ty,
                    value: self.expr()?,
                }
            }
            Tok::Kw(Kw::If) => self.if_stmt()?,
            Tok::Kw(Kw::While) => {
                self.bump();
                let cond = self.header_expr()?;
                StmtKind::While {
                    cond,
                    body: self.block()?,
                }
            }
            Tok::Kw(Kw::For) => {
                self.bump();
                let first = self.ident()?;
                let (index, item) = if self.eat_op(",") {
                    (Some(first), self.ident()?)
                } else {
                    (None, first)
                };
                self.expect_kw(Kw::In, "in")?;
                let iter = self.header_expr()?;
                StmtKind::For {
                    index,
                    item,
                    iter,
                    body: self.block()?,
                }
            }
            Tok::Kw(Kw::Break) => {
                self.bump();
                StmtKind::Break
            }
            Tok::Kw(Kw::Continue) => {
                self.bump();
                StmtKind::Continue
            }
            Tok::Kw(Kw::Return) => {
                self.bump();
                if matches!(self.peek(), Tok::Newline | Tok::Eof)
                    || self.is_op("}")
                    || self.is_op(";")
                {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.expr()?))
                }
            }
            Tok::Kw(Kw::State) => {
                self.bump();
                let name = self.ident()?;
                let ty = if self.eat_op(":") {
                    Some(self.ty()?)
                } else {
                    None
                };
                self.expect_op("=")?;
                self.skip_nl();
                StmtKind::State {
                    name,
                    ty,
                    init: self.expr()?,
                }
            }
            Tok::Kw(Kw::Output) => {
                self.bump();
                StmtKind::Output(self.expr()?)
            }
            _ => {
                let target = self.expr()?;
                let op = match self.peek() {
                    Tok::Op("=") => Some(AssignOp::Set),
                    Tok::Op("+=") => Some(AssignOp::Add),
                    Tok::Op("-=") => Some(AssignOp::Sub),
                    Tok::Op("*=") => Some(AssignOp::Mul),
                    Tok::Op("/=") => Some(AssignOp::Div),
                    Tok::Op("%=") => Some(AssignOp::Rem),
                    _ => None,
                };
                match op {
                    Some(op) => {
                        self.bump();
                        self.skip_nl();
                        StmtKind::Assign {
                            target,
                            op,
                            value: self.expr()?,
                        }
                    }
                    None => StmtKind::Expr(target),
                }
            }
        };
        Ok(Stmt {
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn if_stmt(&mut self) -> PResult<StmtKind> {
        self.bump();
        let cond = self.header_expr()?;
        let then = self.block()?;
        let otherwise = if self.eat_kw(Kw::Else) {
            if self.is_kw(Kw::If) {
                let start = self.span();
                let kind = self.if_stmt()?;
                let span = start.to(self.prev_span());
                Some(Block {
                    stmts: vec![Stmt { kind, span }],
                    span,
                })
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(StmtKind::If {
            cond,
            then,
            otherwise,
        })
    }

    // ---- expressions ----

    pub fn expr(&mut self) -> PResult<Expr> {
        self.binary(0)
    }

    fn binop(&self) -> Option<(BinOp, u8)> {
        let op = match self.peek() {
            Tok::Op(o) => *o,
            _ => return None,
        };
        Some(match op {
            "||" => (BinOp::Or, 1),
            "&&" => (BinOp::And, 2),
            "==" => (BinOp::Eq, 3),
            "!=" => (BinOp::Ne, 3),
            "<" => (BinOp::Lt, 4),
            "<=" => (BinOp::Le, 4),
            ">" => (BinOp::Gt, 4),
            ">=" => (BinOp::Ge, 4),
            "+" => (BinOp::Add, 5),
            "-" => (BinOp::Sub, 5),
            "*" => (BinOp::Mul, 6),
            "/" => (BinOp::Div, 6),
            "%" => (BinOp::Rem, 6),
            _ => return None,
        })
    }

    fn binary(&mut self, min: u8) -> PResult<Expr> {
        let mut left = self.unary()?;
        let base = self.depth;
        while let Some((op, prec)) = self.binop() {
            if prec <= min {
                break;
            }
            // Each operator in a chain nests the tree one level deeper.
            self.enter()?;
            self.bump();
            self.skip_nl();
            let right = self.binary(prec)?;
            let span = left.span.to(right.span);
            left = self.expr_node(ExprKind::Binary(op, Box::new(left), Box::new(right)), span);
        }
        self.depth = base;
        Ok(left)
    }

    fn unary(&mut self) -> PResult<Expr> {
        self.enter()?;
        let r = self.unary_inner();
        self.depth -= 1;
        r
    }

    fn unary_inner(&mut self) -> PResult<Expr> {
        let start = self.span();
        let op = if self.is_op("-") {
            Some(UnOp::Neg)
        } else if self.is_op("!") {
            Some(UnOp::Not)
        } else {
            None
        };
        match op {
            Some(op) => {
                self.bump();
                let inner = self.unary()?;
                let span = start.to(inner.span);
                Ok(self.expr_node(ExprKind::Unary(op, Box::new(inner)), span))
            }
            None => self.postfix(),
        }
    }

    fn is_type_like(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(_) => true,
            ExprKind::Field(base, _) => Self::is_type_like(base),
            _ => false,
        }
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        let base = self.depth;
        loop {
            // Each postfix operation nests the tree one level deeper.
            self.enter()?;
            let start = e.span;
            if self.is_op(".") {
                self.bump();
                let name = self.ident()?;
                let span = start.to(name.span);
                e = self.expr_node(ExprKind::Field(Box::new(e), name), span);
            } else if self.is_op("(") {
                let args = self.args()?;
                let span = start.to(self.prev_span());
                e = self.expr_node(ExprKind::Call(Box::new(e), args), span);
            } else if self.is_op("[") {
                self.bump();
                let index = self.expr()?;
                self.expect_op("]")?;
                let span = start.to(self.prev_span());
                e = self.expr_node(ExprKind::Index(Box::new(e), Box::new(index)), span);
            } else if self.is_op("?") {
                self.bump();
                let span = start.to(self.prev_span());
                e = self.expr_node(ExprKind::Try(Box::new(e)), span);
            } else if self.is_op("{") && !self.no_struct && Self::is_type_like(&e) {
                let fields = self.field_inits()?;
                let span = start.to(self.prev_span());
                e = self.expr_node(ExprKind::Construct(Box::new(e), fields), span);
            } else if self.is_kw(Kw::With) {
                self.bump();
                let fields = self.field_inits()?;
                let span = start.to(self.prev_span());
                e = self.expr_node(ExprKind::With(Box::new(e), fields), span);
            } else {
                self.depth = base;
                return Ok(e);
            }
        }
    }

    fn args(&mut self) -> PResult<Vec<Expr>> {
        self.expect_op("(")?;
        let saved = std::mem::replace(&mut self.no_struct, false);
        let mut args = Vec::new();
        while !self.is_op(")") {
            args.push(self.expr()?);
            if !self.eat_op(",") {
                break;
            }
        }
        self.no_struct = saved;
        self.expect_op(")")?;
        Ok(args)
    }

    fn field_inits(&mut self) -> PResult<Vec<FieldInit>> {
        self.expect_op("{")?;
        let saved = std::mem::replace(&mut self.no_struct, false);
        self.skip_nl();
        let mut out = Vec::new();
        while !self.is_op("}") {
            let name = self.ident()?;
            let value = if self.eat_op(":") {
                self.skip_nl();
                Some(self.expr()?)
            } else {
                None
            };
            out.push(FieldInit { name, value });
            if !self.list_sep("}")? {
                break;
            }
        }
        self.no_struct = saved;
        self.expect_op("}")?;
        Ok(out)
    }

    fn primary(&mut self) -> PResult<Expr> {
        let start = self.span();
        let tok = self.peek().clone();
        let kind = match tok {
            Tok::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            Tok::Float(v) => {
                self.bump();
                ExprKind::Float(v)
            }
            Tok::Str(s) => {
                self.bump();
                ExprKind::Str(s)
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::Ident(_) => ExprKind::Name(self.ident()?),
            Tok::Op(".") => {
                self.bump();
                let name = self.ident()?;
                let args = if self.is_op("(") {
                    Some(self.args()?)
                } else {
                    None
                };
                ExprKind::Variant(name, args)
            }
            Tok::Op("(") => {
                self.bump();
                let saved = std::mem::replace(&mut self.no_struct, false);
                let first = self.expr()?;
                if !self.eat_op(",") {
                    self.no_struct = saved;
                    self.expect_op(")")?;
                    // Parenthesised expression: keep the inner node, widen its span.
                    let mut inner = first;
                    inner.span = start.to(self.prev_span());
                    return Ok(inner);
                }
                let mut items = vec![first];
                while !self.is_op(")") {
                    items.push(self.expr()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.no_struct = saved;
                self.expect_op(")")?;
                ExprKind::Tuple(items)
            }
            Tok::Op("[") => {
                self.bump();
                let saved = std::mem::replace(&mut self.no_struct, false);
                let mut items = Vec::new();
                while !self.is_op("]") {
                    items.push(self.expr()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.no_struct = saved;
                self.expect_op("]")?;
                ExprKind::Array(items)
            }
            Tok::Kw(Kw::Map) => {
                self.bump();
                self.expect_op("[")?;
                let k = self.ty()?;
                self.expect_op(",")?;
                let v = self.ty()?;
                self.expect_op("]")?;
                self.expect_op("{")?;
                let saved = std::mem::replace(&mut self.no_struct, false);
                self.skip_nl();
                let mut entries = Vec::new();
                while !self.is_op("}") {
                    let key = self.expr()?;
                    self.expect_op(":")?;
                    self.skip_nl();
                    let value = self.expr()?;
                    entries.push((key, value));
                    if !self.list_sep("}")? {
                        break;
                    }
                }
                self.no_struct = saved;
                self.expect_op("}")?;
                ExprKind::MapLit(k, v, entries)
            }
            Tok::Kw(Kw::Match) => self.match_expr()?,
            Tok::Kw(Kw::If) => self.if_expr()?,
            Tok::Kw(Kw::Fn) => self.lambda()?,
            _ => return self.error("an expression"),
        };
        let span = start.to(self.prev_span());
        Ok(self.expr_node(kind, span))
    }

    fn lambda(&mut self) -> PResult<ExprKind> {
        self.bump();
        self.expect_op("(")?;
        let mut params = Vec::new();
        while !self.is_op(")") {
            let name = self.ident()?;
            let ty = if self.eat_op(":") {
                Some(self.ty()?)
            } else {
                None
            };
            params.push(LambdaParam { name, ty });
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")")?;
        let ret = if self.eat_op("->") {
            Some(self.ty()?)
        } else {
            None
        };
        let saved = std::mem::replace(&mut self.no_struct, false);
        let body = self.body();
        self.no_struct = saved;
        Ok(ExprKind::Lambda(params, ret, Box::new(body?)))
    }

    /// `if c { a } else if d { b } else { c }`: each branch holds one expression.
    fn if_expr(&mut self) -> PResult<ExprKind> {
        self.bump();
        let cond = self.header_expr()?;
        let then = self.branch_expr()?;
        if !self.eat_kw(Kw::Else) {
            return self.error("`else` (an if used as a value needs both branches)");
        }
        let otherwise = if self.is_kw(Kw::If) {
            let start = self.span();
            let kind = self.if_expr()?;
            let span = start.to(self.prev_span());
            self.expr_node(kind, span)
        } else {
            self.branch_expr()?
        };
        Ok(ExprKind::If(
            Box::new(cond),
            Box::new(then),
            Box::new(otherwise),
        ))
    }

    fn branch_expr(&mut self) -> PResult<Expr> {
        self.expect_op("{")?;
        let saved = std::mem::replace(&mut self.no_struct, false);
        self.skip_nl();
        let e = self.expr();
        self.no_struct = saved;
        let e = e?;
        self.skip_nl();
        self.expect_op("}")?;
        Ok(e)
    }

    fn match_expr(&mut self) -> PResult<ExprKind> {
        self.bump();
        let subject = self.header_expr()?;
        self.expect_op("{")?;
        let saved = std::mem::replace(&mut self.no_struct, false);
        self.skip_nl();
        let mut arms = Vec::new();
        while !self.is_op("}") {
            let start = self.span();
            let pattern = self.pattern()?;
            let guard = if self.eat_kw(Kw::If) {
                Some(self.header_expr()?)
            } else {
                None
            };
            self.expect_op("=>")?;
            self.skip_nl();
            let body = if self.is_op("{") {
                ArmBody::Block(self.block()?)
            } else {
                ArmBody::Expr(self.expr()?)
            };
            arms.push(Arm {
                pattern,
                guard,
                body,
                span: start.to(self.prev_span()),
            });
            if !self.list_sep("}")? {
                break;
            }
        }
        self.no_struct = saved;
        self.expect_op("}")?;
        Ok(ExprKind::Match(Box::new(subject), arms))
    }

    fn pattern(&mut self) -> PResult<Pattern> {
        self.enter()?;
        let r = self.pattern_inner();
        self.depth -= 1;
        r
    }

    fn pattern_inner(&mut self) -> PResult<Pattern> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Ident(s) if s == "_" => {
                self.bump();
                PatternKind::Wildcard
            }
            Tok::Ident(_) => {
                let first = self.ident()?;
                if self.is_op(".") {
                    let mut path = vec![first];
                    while self.eat_op(".") {
                        path.push(self.ident()?);
                    }
                    let name = path.pop().expect("path has at least two names");
                    let args = self.pattern_args()?;
                    PatternKind::Variant(path, name, args)
                } else {
                    PatternKind::Bind(first)
                }
            }
            Tok::Op(".") => {
                self.bump();
                let name = self.ident()?;
                let args = self.pattern_args()?;
                PatternKind::Variant(Vec::new(), name, args)
            }
            Tok::Int(v) => {
                self.bump();
                PatternKind::Int(v)
            }
            Tok::Op("-") => {
                self.bump();
                match self.peek().clone() {
                    Tok::Int(v) => {
                        self.bump();
                        PatternKind::Int(-v)
                    }
                    _ => return self.error("a number"),
                }
            }
            Tok::Str(s) => {
                self.bump();
                PatternKind::Str(s)
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                PatternKind::Bool(true)
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                PatternKind::Bool(false)
            }
            Tok::Op("(") => {
                self.bump();
                let mut items = Vec::new();
                while !self.is_op(")") {
                    items.push(self.pattern()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
                if items.len() < 2 {
                    return Err(Diagnostic::new(
                        "syntax.pattern",
                        start.to(self.prev_span()),
                        "a tuple pattern needs at least two elements",
                    ));
                }
                PatternKind::Tuple(items)
            }
            _ => return self.error("a pattern"),
        };
        Ok(Pattern {
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn pattern_args(&mut self) -> PResult<Vec<Pattern>> {
        let mut out = Vec::new();
        if self.eat_op("(") {
            while !self.is_op(")") {
                out.push(self.pattern()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
        }
        Ok(out)
    }
}
