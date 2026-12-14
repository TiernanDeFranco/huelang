use super::{Body, Diagnostic, Expr, Type};
use crate::ir::{AllocatorMode, HashMapOp};
use std::fmt::Write;

pub(super) fn provider(allocator: AllocatorMode) -> (bool, u64) {
    match allocator {
        AllocatorMode::SlotProvider(id) => (true, id as u64),
        AllocatorMode::Refuse => (false, 0),
        AllocatorMode::Heap | AllocatorMode::Inherit => (true, 0),
    }
}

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
        if operation == HashMapOp::ContainsKey {
            let call = format!("hue_hash_map_contains(&({map}), {bytes})");
            return Ok(self.temp("bool", Some(&call)));
        }
        if operation == HashMapOp::Insert {
            let value = &values[0];
            let payload = self.value(value)?;
            let payload = self.snapshot(value, &payload)?;
            let (allow, provider) = provider(self.allocator);
            let owned = value.ty.needs_drop();
            let call = format!(
                "hue_hash_map_insert(&({map}), {bytes}, &{payload}, sizeof({payload}), {owned}, {allow}, UINT64_C({provider}))"
            );
            return Ok(self.temp("bool", Some(&call)));
        }
        let result = self.empty(expr)?;
        let Type::HashMap(item) = &receiver.ty else {
            unreachable!()
        };
        // Option<@T> uses its null pointer niche. The zero initializer
        // already represents None when the key is absent.
        if expr.ty.optional_boxed_payload().is_some() {
            debug_assert_eq!(operation, HashMapOp::Remove);
            writeln!(
                self.out,
                "    hue_hash_map_remove(&({map}), {bytes}, &{result}, sizeof({result}));"
            )
            .unwrap();
            return Ok(result);
        }
        let (symbol, mode) = if operation == HashMapOp::Get {
            (
                "hue_hash_map_get",
                if item.boxed_payload().is_some() {
                    ", 1"
                } else {
                    ", 0"
                },
            )
        } else {
            ("hue_hash_map_remove", "")
        };
        debug_assert!(matches!(expr.ty, Type::Option(_)));
        writeln!(
            self.out,
            "    {result}.present = {symbol}(&({map}), {bytes}, &{result}.payload, sizeof({result}.payload){mode});"
        )
        .unwrap();
        Ok(result)
    }
}
