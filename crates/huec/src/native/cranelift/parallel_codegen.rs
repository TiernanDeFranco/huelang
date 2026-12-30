//! Compile independent finalized CLIF functions in bounded batches, preserving
//! the original native object definition order and complete relocation data.
//! Cranelift-object is built without its optional unwind feature; this uses
//! the same compile+ModuleReloc conversion as its define_function implementation.
use super::{backend_error, Diagnostic, Span,function_stencils::Store};
use cranelift_codegen::{Context, control::ControlPlane, ir, isa::TargetIsa};
use cranelift_module::{FuncId, Module, ModuleReloc};
use cranelift_object::ObjectModule;

pub(super) struct Pending {
    pub id: FuncId,
    pub span: Span,
    pub function: ir::Function,
}
struct Compiled {
    id: FuncId,
    span: Span,
    alignment: u64,
    code: Vec<u8>,
    relocs: Vec<ModuleReloc>,
}
fn compile_context(isa:&dyn TargetIsa,context:&mut Context,span:Span,cache:Option<&Store>)->Result<(),Diagnostic>{
    if let Some(cache)=cache {
        let (_,hit)=context.compile_with_cache(isa,&mut cache.adapter(),&mut ControlPlane::default())
            .map_err(|e|backend_error(span,format!("{e:?}")))?;
        cache.record_result(hit);
    }else{
        context.compile(isa,&mut ControlPlane::default()).map_err(|e|backend_error(span,format!("{e:?}")))?;
    }
    Ok(())
}
pub(super) fn one(module:&mut ObjectModule,id:FuncId,span:Span,context:&mut Context,cache:Option<&Store>)->Result<(),Diagnostic>{
    if cache.is_none(){return module.define_function(id,context).map_err(|e|backend_error(span,format!("{e:?}")));}
    compile_context(module.isa(),context,span,cache)?;
    let compiled=context.compiled_code().expect("successful compilation");
    let relocs=compiled.buffer.relocs().iter().map(|r|ModuleReloc::from_mach_reloc(r,&context.func,id)).collect::<Vec<_>>();
    module.define_function_bytes(id,compiled.buffer.min_alignment as u64,compiled.buffer.data(),&relocs).map_err(|e|backend_error(span,format!("{e:?}")))
}
fn compile(isa: &dyn TargetIsa, pending: Vec<Pending>,cache:Option<&Store>) -> Result<Vec<Compiled>, Diagnostic> {
    let mut results=Vec::with_capacity(pending.len());
    let mut context=Context::new();
    for Pending{id,span,function} in pending{
        context.func=function;
        compile_context(isa,&mut context,span,cache)?;
        let compiled=context.compiled_code().expect("successful compilation");
        let relocs=compiled.buffer.relocs().iter()
            .map(|r|ModuleReloc::from_mach_reloc(r,&context.func,id)).collect();
        results.push(Compiled{id,span,alignment:compiled.buffer.min_alignment as u64,
            code:compiled.buffer.data().to_vec(),relocs});
        context.clear();
    }
    Ok(results)
}
pub(super) fn define(module:&mut ObjectModule,mut pending:Vec<Pending>,workers:usize,cache:Option<&Store>)->Result<usize,Diagnostic>{
    let n=pending.len();
    if n==0 {return Ok(0);}
    if n==1 {
        let Pending{id,span,function}=pending.pop().unwrap();
        let mut context=Context::for_function(function);
        one(module,id,span,&mut context,cache)?;
        return Ok(1);
    }
    let chunk=n.div_ceil(workers.max(1));
    let actual_workers=n.div_ceil(chunk);
    let results={
        let isa=module.isa();
        std::thread::scope(|scope|{
            let mut input=pending.into_iter();
            let mut handles=Vec::new();
            while input.len()!=0 {
                let group=input.by_ref().take(chunk).collect();
                handles.push(scope.spawn(move||compile(isa,group,cache)));
            }
            let mut results=Vec::with_capacity(n);
            for handle in handles {
                results.extend(handle.join().expect("Cranelift worker completed")?);
            }
            Ok::<_,Diagnostic>(results)
        })?
    };
    for result in results{
        module.define_function_bytes(result.id,result.alignment,&result.code,&result.relocs)
            .map_err(|e|backend_error(result.span,format!("{e:?}")))?;
    }
    Ok(actual_workers)
}
