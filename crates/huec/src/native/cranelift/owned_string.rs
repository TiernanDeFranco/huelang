use super::{Body, NativeValue, backend_error, layout, unsupported};
use crate::{
    diag::Diagnostic,
    ir::{Expr, OwnedStringOp as Op, Type},
};
use cranelift_codegen::ir::{AbiParam, InstBuilder, types};
use cranelift_module::{Linkage, Module};

impl Body<'_, '_> {
    pub(super) fn owned_string(
        &mut self,
        expr: &Expr,
        op: Op,
        args: &[Expr],
    ) -> Result<NativeValue, Diagnostic> {
        let span = expr.span;
        let zero = self.builder.ins().iconst(types::I64, 0);
        let (owner, result) = match op {
            Op::New | Op::WithCapacity | Op::FromString | Op::FromBytes => {
                let result = self.temporary(layout(&expr.ty, span)?);
                let owner = if op == Op::New {
                    result
                } else {
                    self.offset(result, 8)
                };
                for offset in [0, 8, 16] {
                    self.store(zero, owner, offset);
                }
                (owner, result)
            }
            _ => {
                let place = self.place(&args[0])?;
                let owner = self.address(place, span)?;
                (owner, owner)
            }
        };
        match op {
            Op::New => return Ok(NativeValue::Aggregate(owner)),
            Op::Len => return Ok(NativeValue::Scalar(self.load(types::I64, owner, 8))),
            Op::Capacity => return Ok(NativeValue::Scalar(self.load(types::I64, owner, 16))),
            Op::View => {
                return Ok(NativeValue::Pair(
                    self.load(types::I64, owner, 0),
                    self.load(types::I64, owner, 8),
                ));
            }
            _ => {}
        }
        let input = args.last().unwrap();
        let (data, len) = match self.value(input)? {
            NativeValue::Scalar(n) if input.ty == Type::USIZE => (zero, n),
            NativeValue::Pair(data, len) => (data, len),
            _ => return Err(unsupported(span, "invalid @String input")),
        };
        let params =
            super::super::owned_string::parameters(op, self.allocator, self.slot_layout, span)?;
        let [mode, allow, provider, kind] =
            params.map(|v| self.builder.ins().iconst(types::I64, v as i64));
        let mut sig = self.module.make_signature();
        sig.params.extend([AbiParam::new(types::I64); 7]);
        sig.returns.push(AbiParam::new(types::I8).uext());
        let id = self
            .module
            .declare_function("hue_string_extend", Linkage::Import, &sig)
            .map_err(|error| backend_error(span, error))?;
        let helper = self.module.declare_func_in_func(id, self.builder.func);
        let call = self
            .builder
            .ins()
            .call(helper, &[owner, data, len, mode, allow, provider, kind]);
        let success = self.builder.inst_results(call)[0];
        if op == Op::Append {
            return Ok(NativeValue::Scalar(success));
        }
        self.store(success, result, 0);
        Ok(NativeValue::Aggregate(result))
    }
}
