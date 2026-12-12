use super::{Body, NativeValue, Place, backend_error, layout, unsupported};
use crate::{
    diag::{Diagnostic, Span},
    ir::{Expr, ExprKind as E, Type},
};
use cranelift_codegen::ir::{BlockArg, InstBuilder, Value, condcodes::IntCC, types};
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
        let data = self.builder.ins().symbol_value(types::I64, symbol);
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

    pub(super) fn data_pop(
        &mut self,
        array: &Expr,
        option: &Type,
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        let (place, item, _) = Self::data_array_place(array)?;
        let item_layout = layout(item, span)?;
        let (data, len) = self.data_header(place, &array.ty, span)?;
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
        self.write(place, &array.ty, NativeValue::Pair(data, len), span)?;
        self.builder.ins().jump(join, &[]);

        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(NativeValue::Aggregate(result))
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
