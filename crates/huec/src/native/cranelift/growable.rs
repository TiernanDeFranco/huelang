use super::{Body, NativeValue, Place, layout, unsupported};
use crate::{
    diag::{Diagnostic, Span},
    ir::{AllocatorMode, Expr, ExprKind, INITIAL_GROWABLE_CAPACITY, Type},
};
use cranelift_codegen::ir::{AbiParam, BlockArg, InstBuilder, Value, condcodes::IntCC, types};
use cranelift_module::{Linkage, Module};

impl Body<'_, '_> {
    pub(super) fn array_data_and_length(
        &mut self,
        expr: &Expr,
    ) -> Result<Option<(Value, Value)>, Diagnostic> {
        let (place, ty) = match &expr.ty {
            Type::HeapArray(_) | Type::DataArray(..) => (self.place(expr)?, &expr.ty),
            Type::Ptr { inner, .. }
                if matches!(inner.as_ref(), Type::HeapArray(_) | Type::DataArray(..)) =>
            {
                (Place::Address(self.scalar_value(expr)?), inner.as_ref())
            }
            _ => return Ok(None),
        };
        match self.read(place, ty, expr.span)? {
            NativeValue::HeapArray([data, len, _]) | NativeValue::Pair(data, len) => {
                Ok(Some((data, len)))
            }
            _ => Err(unsupported(
                expr.span,
                "growable array needs a native header",
            )),
        }
    }

    pub(super) fn copy_slice(&mut self, expr: &Expr, source: &Expr) -> Result<NativeValue, Diagnostic> {
        let span=expr.span;
        let Type::Option(array)=&expr.ty else {unreachable!()};
        let Type::HeapArray(item)=array.as_ref() else {unreachable!()};
        let elem=layout(item,span)?;
        let NativeValue::Pair(data,len)=self.value(source)? else {return Err(unsupported(span,"copy requires a slice descriptor"));};
        let result=self.temporary(layout(&expr.ty,span)?);
        let zero=self.builder.ins().iconst(types::I64,0);
        let no=self.builder.ins().iconst(types::I8,0);
        let yes=self.builder.ins().iconst(types::I8,1);
        self.store(no,result,0);
        for offset in [8,16,24]{self.store(zero,result,offset);}
        let empty=self.builder.create_block();
        let nonempty=self.builder.create_block();
        let done=self.builder.create_block();
        let is_empty=self.builder.ins().icmp_imm_u(IntCC::Equal,len,0);
        self.builder.ins().brif(is_empty,empty,&[],nonempty,&[]);
        self.builder.switch_to_block(empty);self.builder.seal_block(empty);
        self.store(yes,result,0);self.builder.ins().jump(done,&[]);
        self.builder.switch_to_block(nonempty);self.builder.seal_block(nonempty);
        if self.allocator==AllocatorMode::Refuse {self.builder.ins().jump(done,&[]);}
        else {
            let alloc=self.builder.create_block();
            let copy=self.builder.create_block();
            let cap=if self.slot_layout.is_some(){crate::ir::CUSTOM_SLOT_BYTES as i64}else{i64::MAX};
            let fits=self.builder.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual,len,cap/i64::from(elem.size));
            self.builder.ins().brif(fits,alloc,&[],done,&[]);
            self.builder.switch_to_block(alloc);self.builder.seal_block(alloc);
            let bytes=self.builder.ins().imul_imm_u(len,i64::from(elem.size));
            let dst=if self.slot_layout.is_some(){self.resize_array(zero,zero,bytes,item,elem,span)?}else{let call=self.heap_call(true,bytes,None,span)?;self.builder.inst_results(call)[0]};
            let ok=self.builder.ins().icmp_imm_u(IntCC::NotEqual,dst,0);
            self.builder.ins().brif(ok,copy,&[],done,&[]);
            self.builder.switch_to_block(copy);self.builder.seal_block(copy);
            self.builder.call_memcpy(self.module.target_config(),dst,data,bytes);
            self.store(dst,result,8);self.store(len,result,16);self.store(len,result,24);self.store(yes,result,0);
            self.builder.ins().jump(done,&[]);
        }
        self.builder.switch_to_block(done);self.builder.seal_block(done);
        Ok(NativeValue::Aggregate(result))
    }

    pub(super) fn fill_array(&mut self, expr: &Expr,count:&Expr,initializer:&Expr) -> Result<NativeValue, Diagnostic> {
        let span=expr.span;
        let Type::Option(array)=&expr.ty else {unreachable!()};
        let Type::HeapArray(item)=array.as_ref() else {unreachable!()};
        let elem=layout(item,span)?;
        let len=self.scalar_value(count)?;let value=self.value(initializer)?;
        let result=self.temporary(layout(&expr.ty,span)?);
        let zero=self.builder.ins().iconst(types::I64,0);
        let no=self.builder.ins().iconst(types::I8,0);
        let yes=self.builder.ins().iconst(types::I8,1);
        self.store(no,result,0);
        for offset in [8,16,24]{self.store(zero,result,offset);}
        let empty=self.builder.create_block();
        let nonempty=self.builder.create_block();
        let done=self.builder.create_block();
        let is_empty=self.builder.ins().icmp_imm_u(IntCC::Equal,len,0);
        self.builder.ins().brif(is_empty,empty,&[],nonempty,&[]);
        self.builder.switch_to_block(empty);self.builder.seal_block(empty);
        self.store(yes,result,0);self.builder.ins().jump(done,&[]);
        self.builder.switch_to_block(nonempty);self.builder.seal_block(nonempty);
        if self.allocator==AllocatorMode::Refuse {self.builder.ins().jump(done,&[]);}
        else {
            let alloc=self.builder.create_block();
            let copy=self.builder.create_block();
            let cap=if self.slot_layout.is_some(){crate::ir::CUSTOM_SLOT_BYTES as i64}else{i64::MAX};
            let fits=self.builder.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual,len,cap/i64::from(elem.size));
            self.builder.ins().brif(fits,alloc,&[],done,&[]);
            self.builder.switch_to_block(alloc);self.builder.seal_block(alloc);
            let bytes=self.builder.ins().imul_imm_u(len,i64::from(elem.size));
            let dst=if self.slot_layout.is_some(){self.resize_array(zero,zero,bytes,item,elem,span)?}else{let call=self.heap_call(true,bytes,None,span)?;self.builder.inst_results(call)[0]};
            let ok=self.builder.ins().icmp_imm_u(IntCC::NotEqual,dst,0);
            self.builder.ins().brif(ok,copy,&[],done,&[]);
            self.builder.switch_to_block(copy);self.builder.seal_block(copy);
            let test=self.builder.create_block();let index=self.builder.append_block_param(test,types::I64);
            let body=self.builder.create_block();let filled=self.builder.create_block();
            self.builder.ins().jump(test,&[BlockArg::Value(zero)]);
            self.builder.switch_to_block(test);let more=self.builder.ins().icmp(IntCC::UnsignedLessThan,index,len);
            self.builder.ins().brif(more,body,&[],filled,&[]);
            self.builder.switch_to_block(body);self.builder.seal_block(body);
            let element=self.element_address(dst,index,elem);
            self.write(Place::Address(element),item,value,initializer.span)?;
            let next=self.builder.ins().iadd_imm_u(index,1);self.builder.ins().jump(test,&[BlockArg::Value(next)]);self.builder.seal_block(test);
            self.builder.switch_to_block(filled);self.builder.seal_block(filled);
            self.store(dst,result,8);self.store(len,result,16);self.store(len,result,24);self.store(yes,result,0);
            self.builder.ins().jump(done,&[]);
        }
        self.builder.switch_to_block(done);self.builder.seal_block(done);
        Ok(NativeValue::Aggregate(result))
    }

    pub(super) fn try_push(
        &mut self,
        array: &Expr,
        candidate: &Expr,
        spare: bool,
        span: Span,
    ) -> Result<Value, Diagnostic> {
        let Type::HeapArray(item) = &array.ty else {
            return Err(unsupported(span, "try_push needs a growable array"));
        };
        if !item.growable_element() {
            return Err(unsupported(
                span,
                "try_push requires a supported native array element",
            ));
        }
        let item_layout = layout(item, candidate.span)?;
        if item_layout.align > 16 {
            return Err(unsupported(
                span,
                "growable array item exceeds hosted allocator alignment",
            ));
        }
        let place = self.place(array)?;
        let value = match self.value(candidate)? {
            NativeValue::Aggregate(source)
                if !spare
                    && !matches!(
                        candidate.kind,
                        ExprKind::Local(_)
                            | ExprKind::Record(_)
                            | ExprKind::Array(_)
                            | ExprKind::PackTraitInline { .. }
                    ) =>
            {
                // The candidate may be copied from the backing being grown.
                let snapshot = self.temporary(item_layout);
                self.copy(snapshot, source, item_layout, true);
                NativeValue::Aggregate(snapshot)
            }
            value => value,
        };
        let NativeValue::HeapArray([data, len, cap]) = self.read(place, &array.ty, span)? else {
            return Err(unsupported(span, "try_push needs a native array header"));
        };
        if spare {
            let slot = self.element_address(data, len, item_layout);
            self.write(Place::Address(slot), item, value, candidate.span)?;
            let len = self.builder.ins().iadd_imm_u(len, 1);
            self.write(
                place,
                &array.ty,
                NativeValue::HeapArray([data, len, cap]),
                span,
            )?;
            return Ok(self.builder.ins().iconst(types::I8, 1));
        }

        let append = self.builder.create_block();
        let new_data = self.builder.append_block_param(append, types::I64);
        let new_cap = self.builder.append_block_param(append, types::I64);
        let reject = self.builder.create_block();
        let join = self.builder.create_block();
        let result = self.builder.append_block_param(join, types::I8);
        let full = if self.allocator == AllocatorMode::Refuse {
            reject
        } else {
            self.builder.create_block()
        };
        let fits = self.builder.ins().icmp(IntCC::UnsignedLessThan, len, cap);
        self.builder.ins().brif(
            fits,
            append,
            &[BlockArg::Value(data), BlockArg::Value(cap)],
            full,
            &[],
        );

        if full != reject {
            self.builder.switch_to_block(full);
            self.builder.seal_block(full);
            let grow = self.builder.create_block();
            let max_bytes = if self.slot_layout.is_some() {
                crate::ir::CUSTOM_SLOT_BYTES as i64
            } else {
                i64::MAX
            };
            let limit = max_bytes / i64::from(item_layout.size);
            let can_grow = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, cap, limit);
            self.builder.ins().brif(can_grow, grow, &[], reject, &[]);

            self.builder.switch_to_block(grow);
            self.builder.seal_block(grow);
            let initial = self
                .builder
                .ins()
                .iconst(types::I64, INITIAL_GROWABLE_CAPACITY as i64);
            let doubled = self.builder.ins().iadd(cap, cap);
            let empty = self.builder.ins().icmp_imm_u(IntCC::Equal, cap, 0);
            let target = self.builder.ins().select(empty, initial, doubled);
            let capped = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedGreaterThan, target, limit);
            let limit = self.builder.ins().iconst(types::I64, limit);
            let target = self.builder.ins().select(capped, limit, target);
            let bytes = self
                .builder
                .ins()
                .imul_imm_u(target, i64::from(item_layout.size));
            let allocated = self.resize_array(data, len, bytes, item, item_layout, span)?;
            let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, allocated, 0);
            self.builder.ins().brif(
                present,
                append,
                &[BlockArg::Value(allocated), BlockArg::Value(target)],
                reject,
                &[],
            );
        }

        self.builder.switch_to_block(append);
        self.builder.seal_block(append);
        let slot = self.element_address(new_data, len, item_layout);
        self.write(Place::Address(slot), item, value, candidate.span)?;
        let len = self.builder.ins().iadd_imm_u(len, 1);
        self.write(
            place,
            &array.ty,
            NativeValue::HeapArray([new_data, len, new_cap]),
            span,
        )?;
        let accepted = self.builder.ins().iconst(types::I8, 1);
        self.builder.ins().jump(join, &[BlockArg::Value(accepted)]);

        self.builder.switch_to_block(reject);
        self.builder.seal_block(reject);
        if item.needs_drop() {
            self.drop_owned_value(value, item, candidate.span)?;
        }
        let refused = self.builder.ins().iconst(types::I8, 0);
        self.builder.ins().jump(join, &[BlockArg::Value(refused)]);

        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(result)
    }

    fn resize_array(
        &mut self,
        data: Value,
        len: Value,
        bytes: Value,
        element: &Type,
        layout: super::Layout,
        span: Span,
    ) -> Result<Value, Diagnostic> {
        let mut signature = self.module.make_signature();
        let (symbol, args) = if let Some(slots) = self.slot_layout {
            let initialized = self.builder.ins().imul_imm_u(len, i64::from(layout.size));
            let alignment = self
                .builder
                .ins()
                .iconst(types::I64, i64::from(layout.align));
            let AllocatorMode::SlotProvider(provider) = self.allocator else {
                return Err(unsupported(
                    span,
                    "custom array growth needs a selected slot pool",
                ));
            };
            let provider = self.builder.ins().iconst(types::I64, provider as i64);
            let kind = self
                .builder
                .ins()
                .iconst(types::I64, slots.array(element, span)? as i64);
            (
                "hue_c_slot_resize",
                vec![provider, kind, data, initialized, bytes, alignment],
            )
        } else {
            ("realloc", vec![data, bytes])
        };
        signature
            .params
            .extend(args.iter().map(|_| AbiParam::new(types::I64)));
        signature.returns.push(AbiParam::new(types::I64));
        let id = self
            .module
            .declare_function(symbol, Linkage::Import, &signature)
            .map_err(|error| super::backend_error(span, error))?;
        let callee = self.module.declare_func_in_func(id, self.builder.func);
        let call = self.builder.ins().call(callee, &args);
        Ok(self.builder.inst_results(call)[0])
    }

    pub(super) fn drop_elements(
        &mut self,
        item: &Type,
        data: Value,
        len: Value,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if !item.needs_drop() {
            return Ok(());
        }
        let layout = layout(item, span)?;
        let test = self.builder.create_block();
        let remaining = self.builder.append_block_param(test, types::I64);
        let body = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.ins().jump(test, &[BlockArg::Value(len)]);

        self.builder.switch_to_block(test);
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, remaining, 0);
        self.builder.ins().brif(live, body, &[], done, &[]);

        self.builder.switch_to_block(body);
        self.builder.seal_block(body);
        let index = self.builder.ins().iadd_imm_u(remaining, -1);
        let slot = self.element_address(data, index, layout);
        let value = self.read(Place::Address(slot), item, span)?;
        self.drop_owned_value(value, item, span)?;
        self.builder.ins().jump(test, &[BlockArg::Value(index)]);
        self.builder.seal_block(test);

        self.builder.switch_to_block(done);
        self.builder.seal_block(done);
        Ok(())
    }
}
