use super::{Body, NativeValue, Place, backend_error, layout, unsupported};
use crate::{
    diag::{Diagnostic, Span},
    ir::{Expr, ExprKind as E, Type},
};
use cranelift_codegen::ir::{AbiParam, BlockArg, InstBuilder, TrapCode, Value, condcodes::IntCC, types};
use cranelift_module::{DataDescription, Linkage, Module};

impl Body<'_, '_> {
    pub(super) fn initialize_data_array(
        &mut self,
        function: usize,
        local: usize,
        ty: &Type,
        elements: &[Expr],
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        let Type::DataArray(item, capacity) = ty else {
            return Err(unsupported(
                span,
                "data-stack initializer needs a bounded local",
            ));
        };
        if elements.len() > *capacity || !item.is_copy() {
            return Err(unsupported(span, "invalid data-stack initializer"));
        }
        let item_layout = layout(item, span)?;
        if let Some(&slot) = self.virtual_regions.get(&local) {
            let region = self.stack_address(slot);
            let data = self.data_region_call("hue_ds_begin", &[region], true, span)?.unwrap();
            if !elements.is_empty() {
                let bytes = self.builder.ins().iconst(types::I64, i64::from(item_layout.size) * elements.len() as i64);
                let ok = self.data_region_call("hue_ds_prefix", &[region, bytes], true, span)?.unwrap();
                self.builder.ins().trapz(ok, TrapCode::unwrap_user(2));
            }
            for (index, element) in elements.iter().enumerate() {
                let value = self.value(element)?;
                let at = self.offset(data, item_layout.size * index as u32);
                self.write(Place::Address(at), item, value, element.span)?;
            }
            let len = self.builder.ins().iconst(types::I64, elements.len() as i64);
            return Ok(NativeValue::Pair(data, len));
        }
        let data = if let Some(&slot)=self.frame_regions.get(&local) {
            self.stack_address(slot)
        }else{
            let region = if let Some(&id) = self.data_regions.get(&local) {
                id
            } else {
            let storage = layout::data_stack_region(item_layout, *capacity, span)?;
            let id = self
                .module
                .declare_data(
                    &format!("hue_data_stack_{function}_{local}"),
                    Linkage::Local,
                    true,
                    false,
                )
                .map_err(|error| backend_error(span, error))?;
            let mut contents = DataDescription::new();
            contents.set_align(u64::from(storage.align));
            contents.define_zeroinit(storage.size as usize);
            self.module
                .define_data(id, &contents)
                .map_err(|error| backend_error(span, error))?;
            self.data_regions.insert(local, id);
            id
        };
            let symbol = self.module.declare_data_in_func(region, self.builder.func);
            self.builder.ins().symbol_value(types::I64, symbol)
        };
        for (index, element) in elements.iter().enumerate() {
            let value = self.value(element)?;
            let slot = self.offset(data, item_layout.size * index as u32);
            self.write(Place::Address(slot), item, value, element.span)?;
        }
        let len = self.builder.ins().iconst(types::I64, elements.len() as i64);
        Ok(NativeValue::Pair(data, len))
    }

    pub(super) fn data_push(
        &mut self,
        array: &Expr,
        candidate: &Expr,
        fallible: bool,
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        let (place, item, capacity) = Self::data_array_place(array)?;
        let item_layout = layout(item, candidate.span)?;
        let value = self.value(candidate)?;
        let (data, len) = self.data_header(place, &array.ty, span)?;

        let outcome = if fallible {
            let append = self.builder.create_block();
            let join = self.builder.create_block();
            let result = self.builder.append_block_param(join, types::I8);
            let fits = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, len, capacity as i64);
            let refused = self.builder.ins().iconst(types::I8, 0);
            self.builder
                .ins()
                .brif(fits, append, &[], join, &[BlockArg::Value(refused)]);
            self.builder.switch_to_block(append);
            self.builder.seal_block(append);
            Some((join, result))
        } else {
            None
        };

        if let Place::Local(local) = place {
            if let Some(&slot) = self.virtual_regions.get(&local) {
                let region = self.stack_address(slot);
                let new_len = self.builder.ins().iadd_imm_u(len, 1);
                let bytes = self.builder.ins().imul_imm_u(new_len, i64::from(item_layout.size));
                // Fast path: the compiler already proved the logical capacity,
                // and committed bytes never shrink during a live region.
                let slow = self.builder.create_block();
                let ready = self.builder.create_block();
                let committed = self.load(types::I64, region, 16);
                let resident = self.builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, bytes, committed);
                self.builder.ins().brif(resident, ready, &[], slow, &[]);
                self.builder.switch_to_block(slow);
                self.builder.seal_block(slow);
                let ok = self.data_region_call("hue_ds_prefix", &[region, bytes], true, span)?.unwrap();
                // try_push is fallible for the verified logical capacity, not
                // OS resource exhaustion. An unexpected false would contradict
                // the verifier's initialized-prefix facts.
                self.builder.ins().trapz(ok, TrapCode::unwrap_user(2));
                self.builder.ins().jump(ready, &[]);
                self.builder.switch_to_block(ready);
                self.builder.seal_block(ready);
            }
        }
        let slot = self.element_address(data, len, item_layout);
        self.write(Place::Address(slot), item, value, candidate.span)?;
        let len = self.builder.ins().iadd_imm_u(len, 1);
        self.write(place, &array.ty, NativeValue::Pair(data, len), span)?;

        if let Some((join, result)) = outcome {
            let accepted = self.builder.ins().iconst(types::I8, 1);
            self.builder.ins().jump(join, &[BlockArg::Value(accepted)]);
            self.builder.switch_to_block(join);
            self.builder.seal_block(join);
            Ok(NativeValue::Scalar(result))
        } else {
            Ok(NativeValue::Unit)
        }
    }

    pub(super) fn data_truncate(&mut self,array:&Expr,length:&Expr,span:Span)->Result<NativeValue,Diagnostic>{
        let NativeValue::Scalar(requested)=self.value(length)? else{return Err(unsupported(span,"truncate requires usize"));};
        let (place,header)=if matches!(array.ty,Type::HeapArray(_)){
            let place=self.place(array)?;
            let NativeValue::HeapArray([data,len,cap])=self.read(place,&array.ty,span)? else{return Err(unsupported(span,"owned truncate needs a native heap-array header"));};
            let shorten=self.builder.ins().icmp(IntCC::UnsignedLessThan,requested,len);
            let next=self.builder.ins().select(shorten,requested,len);
            (place,NativeValue::HeapArray([data,next,cap]))
        }else{
            let (place,_,_)=Self::data_array_place(array)?;
            let (data,len)=self.data_header(place,&array.ty,span)?;
            let shorten=self.builder.ins().icmp(IntCC::UnsignedLessThan,requested,len);
            let next=self.builder.ins().select(shorten,requested,len);
            (place,NativeValue::Pair(data,next))
        };
        self.write(place,&array.ty,header,span)?;
        Ok(NativeValue::Unit)
    }

    pub(super) fn data_clear(&mut self,array:&Expr,span:Span)->Result<NativeValue,Diagnostic>{
        let zero=self.builder.ins().iconst(types::I64,0);
        let (place,header)=if matches!(array.ty,Type::HeapArray(_)){
            let place=self.place(array)?;
            let NativeValue::HeapArray([data,_,cap])=self.read(place,&array.ty,span)? else{return Err(unsupported(span,"owned clear needs a native heap-array header"));};
            (place,NativeValue::HeapArray([data,zero,cap]))
        }else{
            let (place,_,_)=Self::data_array_place(array)?;
            let (data,_)=self.data_header(place,&array.ty,span)?;
            (place,NativeValue::Pair(data,zero))
        };
        self.write(place,&array.ty,header,span)?;
        Ok(NativeValue::Unit)
    }

    pub(super) fn data_remove(&mut self,array:&Expr,index:&Expr,option:&Type,span:Span)->Result<NativeValue,Diagnostic>{
        let NativeValue::Scalar(index)=self.value(index)? else{return Err(unsupported(span,"remove requires usize"));};
        let (place,item,data,len,cap)=if let Type::HeapArray(item)=&array.ty{
            let place=self.place(array)?;
            let NativeValue::HeapArray([data,len,cap])=self.read(place,&array.ty,span)? else{return Err(unsupported(span,"owned remove needs a native heap-array header"));};
            (place,item.as_ref(),data,len,Some(cap))
        }else{
            let (place,item,_)=Self::data_array_place(array)?;
            let (data,len)=self.data_header(place,&array.ty,span)?;
            (place,item,data,len,None)
        };
        let item_layout=layout(item,span)?;
        let result=self.temporary(layout(option,span)?);
        let present=self.builder.ins().icmp(IntCC::UnsignedLessThan,index,len);
        self.store(present,result,0);
        let take=self.builder.create_block();let shift=self.builder.create_block();let finish=self.builder.create_block();let join=self.builder.create_block();
        self.builder.ins().brif(present,take,&[],join,&[]);
        self.builder.switch_to_block(take);self.builder.seal_block(take);
        let last=self.builder.ins().iadd_imm_u(len,-1);
        let slot=self.element_address(data,index,item_layout);
        let payload=self.offset(result,layout::payload_offset(item,span)?);
        let value=self.read(Place::Address(slot),item,span)?;
        self.write(Place::Address(payload),item,value,span)?;
        let has_suffix=self.builder.ins().icmp(IntCC::UnsignedLessThan,index,last);
        self.builder.ins().brif(has_suffix,shift,&[],finish,&[]);
        self.builder.switch_to_block(shift);self.builder.seal_block(shift);
        let next=self.builder.ins().iadd_imm_u(index,1);
        let src=self.element_address(data,next,item_layout);
        let count=self.builder.ins().isub(last,index);
        let bytes=self.builder.ins().imul_imm(count,i64::from(item_layout.size));
        self.builder.call_memmove(self.module.target_config(),slot,src,bytes);
        self.builder.ins().jump(finish,&[]);
        self.builder.switch_to_block(finish);self.builder.seal_block(finish);
        let header=if let Some(cap)=cap{NativeValue::HeapArray([data,last,cap])}else{NativeValue::Pair(data,last)};
        self.write(place,&array.ty,header,span)?;
        self.builder.ins().jump(join,&[]);
        self.builder.switch_to_block(join);self.builder.seal_block(join);
        Ok(NativeValue::Aggregate(result))
    }

    pub(super) fn data_pop(
        &mut self,
        array: &Expr,
        option: &Type,
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        let (place,item,data,len,cap)=if let Type::HeapArray(item)=&array.ty {
            let place=self.place(array)?;
            let NativeValue::HeapArray([data,len,cap])=self.read(place,&array.ty,span)? else {
                return Err(unsupported(span,"owned pop needs a native heap-array header"));
            };
            (place,item.as_ref(),data,len,Some(cap))
        }else{
            let (place,item,_)=Self::data_array_place(array)?;
            let (data,len)=self.data_header(place,&array.ty,span)?;
            (place,item,data,len,None)
        };
        let item_layout = layout(item, span)?;
        let result = self.temporary(layout(option, span)?);
        let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, len, 0);
        self.store(present, result, 0);
        let take = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.ins().brif(present, take, &[], join, &[]);

        self.builder.switch_to_block(take);
        self.builder.seal_block(take);
        let len = self.builder.ins().iadd_imm_u(len, -1);
        let slot = self.element_address(data, len, item_layout);
        let payload = self.offset(result, layout::payload_offset(item, span)?);
        let value = self.read(Place::Address(slot), item, span)?;
        self.write(Place::Address(payload), item, value, span)?;
        let header=if let Some(cap)=cap {NativeValue::HeapArray([data,len,cap])}else{NativeValue::Pair(data,len)};
        self.write(place, &array.ty, header, span)?;
        self.builder.ins().jump(join, &[]);

        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(NativeValue::Aggregate(result))
    }

    pub(super) fn lower_virtual_byte_fill(&mut self, fill:&super::super::bulk_stack::Fill<'_>, exit:cranelift_codegen::ir::Block)->Result<(),Diagnostic>{
        let span=fill.value.span;
        let cursor=self.scalar_value(fill.cursor)?;
        let bound=self.scalar_value(fill.bound)?;
        let body=self.builder.create_block();
        let fits=self.builder.ins().icmp(IntCC::UnsignedLessThan,cursor,bound);
        self.builder.ins().brif(fits,body,&[],exit,&[]);
        self.builder.switch_to_block(body);
        self.builder.seal_block(body);
        let (place,_,capacity)=Self::data_array_place(fill.array)?;
        let (data,len)=self.data_header(place,&fill.array.ty,span)?;
        let count=self.builder.ins().isub(bound,cursor);
        let cap=self.builder.ins().iconst(types::I64,capacity as i64);
        let valid=self.builder.ins().icmp(IntCC::UnsignedLessThanOrEqual,len,cap);
        self.builder.ins().trapz(valid,TrapCode::unwrap_user(2));
        let room=self.builder.ins().isub(cap,len);
        let fits=self.builder.ins().icmp(IntCC::UnsignedLessThanOrEqual,count,room);
        self.builder.ins().trapz(fits,TrapCode::unwrap_user(2));
        let Place::Local(local)=place else{unreachable!()};
        let region=self.stack_address(self.virtual_regions[&local]);
        let final_len=self.builder.ins().iadd(len,count);
        let cursor_place=self.place(fill.cursor)?;
        if fill.uniform_byte {
            let byte=self.scalar_value(fill.value)?;
            let byte=self.builder.ins().uextend(types::I64,byte);
            self.data_region_call("hue_ds_fill_u8",&[region,len,count,byte],false,span)?;
            self.write(cursor_place,&fill.cursor.ty,NativeValue::Scalar(bound),span)?;
        }else{
            let Type::DataArray(element,_) = &fill.array.ty else {unreachable!()};
            let item_layout=layout(element,span)?;
            let bytes=self.builder.ins().imul_imm_u(final_len,i64::from(item_layout.size));
            let ok=self.data_region_call("hue_ds_prefix",&[region,bytes],true,span)?.unwrap();
            self.builder.ins().trapz(ok,TrapCode::unwrap_user(2));
            let loop_body=self.builder.create_block();
            let next=self.builder.append_block_param(loop_body,types::I64);
            let done=self.builder.create_block();
            self.builder.ins().jump(loop_body,&[BlockArg::Value(len)]);
            self.builder.switch_to_block(loop_body);
            if let Some(binder)=fill.binder {
                let current=self.scalar_value(fill.cursor)?;
                self.write(Place::Local(binder),&Type::USIZE,NativeValue::Scalar(current),span)?;
            }
            let value=self.value(fill.value)?;
            let dest=self.element_address(data,next,item_layout);
            self.write(Place::Address(dest),element,value,span)?;
            let current=self.scalar_value(fill.cursor)?;
            let cursor_next=self.builder.ins().iadd_imm_u(current,1);
            self.write(cursor_place,&fill.cursor.ty,NativeValue::Scalar(cursor_next),span)?;
            let next=self.builder.ins().iadd_imm_u(next,1);
            let more=self.builder.ins().icmp(IntCC::UnsignedLessThan,cursor_next,bound);
            self.builder.ins().brif(more,loop_body,&[BlockArg::Value(next)],done,&[]);
            self.builder.seal_block(loop_body);
            self.builder.switch_to_block(done);
            self.builder.seal_block(done);
        }
        if let Some(binder)=fill.binder {
            self.write(Place::Local(binder),&Type::USIZE,NativeValue::Scalar(bound),span)?;
        }
        self.write(place,&fill.array.ty,NativeValue::Pair(data,final_len),span)?;
        self.builder.ins().jump(exit,&[]);
        Ok(())
    }

    pub(super) fn end_virtual_data_array(&mut self, local: usize, span: Span) -> Result<(), Diagnostic> {
        let region = self.stack_address(self.virtual_regions[&local]);
        self.data_region_call("hue_ds_end", &[region], false, span)?;
        Ok(())
    }

    fn data_region_call(&mut self, symbol: &str, args: &[Value], result: bool, span: Span) -> Result<Option<Value>, Diagnostic> {
        let mut signature = self.module.make_signature();
        signature.params.resize(args.len(), AbiParam::new(types::I64));
        if result { signature.returns.push(AbiParam::new(types::I64)); }
        let id = self.module.declare_function(symbol, Linkage::Import, &signature)
            .map_err(|error| backend_error(span, error))?;
        let callee = self.module.declare_func_in_func(id, self.builder.func);
        let call = self.builder.ins().call(callee, args);
        Ok(self.builder.inst_results(call).first().copied())
    }

    fn data_array_place(array: &Expr) -> Result<(Place, &Type, usize), Diagnostic> {
        match (&array.kind, &array.ty) {
            (E::Local(local), Type::DataArray(item, capacity)) => {
                Ok((Place::Local(*local), item, *capacity))
            }
            _ => Err(unsupported(
                array.span,
                "data-stack mutation requires a bounded local",
            )),
        }
    }

    fn data_header(
        &mut self,
        place: Place,
        ty: &Type,
        span: Span,
    ) -> Result<(Value, Value), Diagnostic> {
        match self.read(place, ty, span)? {
            NativeValue::Pair(data, len) => Ok((data, len)),
            _ => Err(unsupported(span, "data-stack array needs a native header")),
        }
    }
}
