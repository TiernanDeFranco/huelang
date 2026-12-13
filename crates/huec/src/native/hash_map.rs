use super::{Body, Diagnostic, Expr, Type};
use crate::ir::{AllocatorMode, HashMapOp};
use std::fmt::Write;

impl Body<'_> {
    pub(super) fn hash_map(
        &mut self,
        expr: &Expr,
        operation: HashMapOp,
        args: &[Expr],
    ) -> Result<String, Diagnostic> {
        let Some((receiver, operands)) = args.split_first() else {
            return self.empty(expr);
        };
        let map = self.place(receiver)?;
        let [key, values @ ..] = operands else {
            return Ok(format!("({map}).len"));
        };
        let key_value = self.value(key)?;
        let key = self.snapshot(key, &key_value)?;
        let bytes = format!("{key}.data, {key}.len");
        if operation == HashMapOp::Insert {
            let value = &values[0];
            let payload = self.value(value)?;
            let payload = self.snapshot(value, &payload)?;
            let allow = matches!(self.allocator, AllocatorMode::Heap | AllocatorMode::Inherit);
            let call = format!(
                "hue_hash_map_insert(&({map}), {bytes}, &{payload}, sizeof({payload}), {allow})"
            );
            return Ok(self.temp("bool", Some(&call)));
        }
        let result = self.empty(expr)?;
        let symbol = if operation == HashMapOp::Get {
            "hue_hash_map_get"
        } else {
            "hue_hash_map_remove"
        };
        debug_assert!(matches!(expr.ty, Type::Option(_)));
        writeln!(
            self.out,
            "    {result}.present = {symbol}(&({map}), {bytes}, &{result}.payload, sizeof({result}.payload));"
        )
        .unwrap();
        Ok(result)
    }
}
