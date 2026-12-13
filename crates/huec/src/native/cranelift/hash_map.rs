use super::{Body, NativeValue, Place, backend_error, layout, unsupported};
use crate::{
    diag::{Diagnostic, Span},
    ir::{Expr, HashMapOp, Type},
};
use cranelift_codegen::ir::{AbiParam, InstBuilder, Value, types};
use cranelift_module::{Linkage, Module};

impl Body<'_, '_> {
    pub(super) fn hash_map(
        &mut self,
        expr: &Expr,
        operation: HashMapOp,
        args: &[Expr],
    ) -> Result<NativeValue, Diagnostic> {
        let span = expr.span;
        let Some((receiver, operands)) = args.split_first() else {
            let address = self.temporary(layout(&expr.ty, span)?);
            let zero = self.builder.ins().iconst(types::I64, 0);
            for offset in [0, 8, 16] {
                self.store(zero, address, offset);
            }
            return Ok(NativeValue::Aggregate(address));
        };
        let place = self.place(receiver)?;
        let map = self.address(place, span)?;
        let [key, values @ ..] = operands else {
            return Ok(NativeValue::Scalar(self.load(types::I64, map, 8)));
        };
        let NativeValue::Pair(bytes, len) = self.value(key)? else {
            return Err(unsupported(key.span, "hash map keys require a string view"));
        };
        if operation == HashMapOp::ContainsKey {
            let present =
                self.hash_map_call("hue_hash_map_contains", &[map, bytes, len], true, span)?;
            return Ok(NativeValue::Scalar(
                present.expect("membership returns a boolean"),
            ));
        }
        if operation == HashMapOp::Insert {
            let item = &values[0];
            let item_layout = layout(&item.ty, item.span)?;
            let value = self.value(item)?;
            let snapshot = self.temporary(item_layout);
            self.write(Place::Address(snapshot), &item.ty, value, item.span)?;
            let width = self
                .builder
                .ins()
                .iconst(types::I64, i64::from(item_layout.size));
            let (permit, provider) = super::super::hash_map::provider(self.allocator);
            let provider = self.builder.ins().iconst(types::I64, provider as i64);
            let owned = self
                .builder
                .ins()
                .iconst(types::I8, i64::from(item.ty.needs_drop()));
            let permit = self.builder.ins().iconst(types::I8, i64::from(permit));
            let result = self.hash_map_call(
                "hue_hash_map_insert",
                &[map, bytes, len, snapshot, width, owned, permit, provider],
                true,
                span,
            )?;
            return Ok(NativeValue::Scalar(
                result.expect("insertion provides a boolean"),
            ));
        }

        let Type::Option(payload) = &expr.ty else {
            unreachable!()
        };
        let result = self.temporary(layout(&expr.ty, span)?);
        if expr.ty.optional_boxed_payload().is_some() {
            debug_assert_eq!(operation, HashMapOp::Remove);
            let zero = self.builder.ins().iconst(types::I64, 0);
            let width = self.builder.ins().iconst(types::I64, 8);
            self.store(zero, result, 0);
            self.hash_map_call(
                "hue_hash_map_remove",
                &[map, bytes, len, result, width],
                true,
                span,
            )?;
            return Ok(NativeValue::Scalar(self.load(types::I64, result, 0)));
        }
        let out = self.offset(result, super::layout::payload_offset(payload, span)?);
        let width = self
            .builder
            .ins()
            .iconst(types::I64, i64::from(layout(payload, span)?.size));
        let present = if operation == HashMapOp::Get {
            let Type::HashMap(item) = &receiver.ty else {
                unreachable!()
            };
            let indirect = self
                .builder
                .ins()
                .iconst(types::I64, i64::from(item.boxed_payload().is_some()));
            self.hash_map_call(
                "hue_hash_map_get",
                &[map, bytes, len, out, width, indirect],
                true,
                span,
            )?
        } else {
            self.hash_map_call(
                "hue_hash_map_remove",
                &[map, bytes, len, out, width],
                true,
                span,
            )?
        }
        .expect("lookup or removal provides a boolean");
        self.store(present, result, 0);
        Ok(NativeValue::Aggregate(result))
    }

    pub(super) fn hash_map_drop(&mut self, address: Value, span: Span) -> Result<(), Diagnostic> {
        self.hash_map_call("hue_hash_map_drop", &[address], false, span)?;
        Ok(())
    }

    fn hash_map_call(
        &mut self,
        symbol: &str,
        args: &[Value],
        returns_bool: bool,
        span: Span,
    ) -> Result<Option<Value>, Diagnostic> {
        let mut signature = self.module.make_signature();
        signature.params.extend(
            args.iter()
                .map(|&value| AbiParam::new(self.builder.func.dfg.value_type(value))),
        );
        if returns_bool {
            signature.returns.push(AbiParam::new(types::I8));
        }
        let id = self
            .module
            .declare_function(symbol, Linkage::Import, &signature)
            .map_err(|error| backend_error(span, error))?;
        let callee = self.module.declare_func_in_func(id, self.builder.func);
        let call = self.builder.ins().call(callee, args);
        Ok(self.builder.inst_results(call).first().copied())
    }
}
