use super::{Body, Diagnostic, Expr, Span, Type, plan::SlotLayout, unsupported};
use crate::ir::{AllocatorMode, Int, OwnedStringOp as Op};
use std::fmt::Write;

pub(super) const BYTE: Type = Type::Int(Int {
    signed: false,
    bits: 8,
});

pub(super) fn parameters(
    op: Op,
    allocator: AllocatorMode,
    slots: Option<SlotLayout<'_>>,
    span: Span,
) -> Result<[u64; 4], Diagnostic> {
    let mode = match op {
        Op::WithCapacity => 0,
        Op::FromString => 1,
        Op::FromBytes => 2,
        Op::Append => 3,
        _ => return Err(unsupported(span, "invalid allocating String operation")),
    };
    let (provider, kind) = match (allocator, slots) {
        (AllocatorMode::SlotProvider(id), Some(slots)) => {
            (id as u64, slots.array(&BYTE, span)? as u64)
        }
        (AllocatorMode::Refuse, _) | (AllocatorMode::Heap, None) => (0, 0),
        _ => {
            return Err(unsupported(
                span,
                "inconsistent allocation provider for @String",
            ));
        }
    };
    Ok([
        mode,
        u64::from(allocator != AllocatorMode::Refuse),
        provider,
        kind,
    ])
}

impl Body<'_> {
    pub(super) fn owned_string(
        &mut self,
        expr: &Expr,
        op: Op,
        args: &[Expr],
    ) -> Result<String, Diagnostic> {
        match op {
            Op::New => return Ok(self.temp("hue_owned_string", Some("{0}"))),
            Op::Len | Op::Capacity | Op::View => {
                let owner = self.place(&args[0])?;
                return match op {
                    Op::Len => Ok(format!("({owner}).len")),
                    Op::Capacity => Ok(format!("({owner}).cap")),
                    _ => self.snapshot(expr, &format!("{{({owner}).data, ({owner}).len}}")),
                };
            }
            _ => {}
        }
        let [mode, allow, provider, kind] =
            parameters(op, self.allocator, self.slot_layout, expr.span)?;
        let input = args.last().unwrap();
        let value = self.value(input)?;
        let (data, len) = if op == Op::WithCapacity {
            ("NULL".into(), value)
        } else {
            let view = self.snapshot(input, &value)?;
            (format!("{view}.data"), format!("{view}.len"))
        };
        let call = |owner: &str| {
            format!(
                "hue_string_extend(&({owner}), {data}, {len}, {mode}, {allow}, {provider}, {kind})"
            )
        };
        if op == Op::Append {
            let owner = self.place(&args[0])?;
            return Ok(self.temp("bool", Some(&call(&owner))));
        }
        let result = self.snapshot(expr, "{0}")?;
        let init = call(&format!("{result}.payload"));
        writeln!(self.out, "    {result}.present = {init};").unwrap();
        Ok(result)
    }
}
