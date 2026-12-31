//! Optional offline projection of draw declarations from selected typed roots.
//! All original functions and both resource variants are validated first.
//! The existing lowering/validation is run again on structurally projected source.
use super::{checked,draw,modules,parse_module,push,ShaderError,Source};
use naga::{Expression,Handle,GlobalVariable,Function,Module,ShaderStage,TypeInner,AddressSpace,compact::{compact,KeepUnused},valid::ImmediateSlots};
use std::collections::{HashMap,HashSet};

pub(super) fn project(source:Source)->Result<Source,ShaderError>{
    // First slice deliberately preserves all existing validation and draw limits
    // even for dormant declarations. No larger or invalid program can sneak in.
    let (lowered,values)=push::lower(source.edit(Vec::new()))?;
    parse_module(&lowered.bindless)?;
    let module=parse_module(&lowered.fallback)?;
    let info=checked(&module,&lowered.fallback)?;
    if module.entry_points.len()!=2 || !module.entry_points.iter().any(|e| e.stage==ShaderStage::Vertex) ||
       !module.entry_points.iter().any(|e| e.stage==ShaderStage::Fragment) {
        return Err(source.error(0,"reachable draw projection requires one vertex and one fragment entry"));
    }

    let all_functions=names(&module,&source)?;
    let mut compacted=module.clone();
    compact(&mut compacted,KeepUnused::No);
    let live_functions=names(&compacted,&source)?;
    if !live_functions.is_subset(&all_functions) ||
       module.entry_points.iter().map(|e|(&e.name,e.stage)).collect::<Vec<_>>()
          !=compacted.entry_points.iter().map(|e|(&e.name,e.stage)).collect::<Vec<_>>() {
        return Err(source.error(0,"selected draw entry identity mismatch"));
    }

    let mut resources=HashMap::new();
    let mut all_draw=HashSet::new();
    let mut slots=HashSet::new();
    let mut immediate=None;
    for (handle,global) in module.global_variables.iter() {
        if let Some(rb)=global.binding {
            let name=global.name.as_deref().ok_or_else(||source.error(0,"unnamed selected draw binding"))?;
            let binding=lowered.bindings.get(rb.binding as usize)
                .filter(|b|rb.group==0 && u32::from(b.slot)==rb.binding && b.name==draw::public_resource_name(name))
                .ok_or_else(||source.error(0,"selected draw binding identity mismatch"))?;
            if !slots.insert(binding.slot) || !all_draw.insert(name.to_owned()) {
                return Err(source.error(0,"duplicate selected draw binding identity"));
            }
            resources.insert(handle,name.to_owned());
        }
        if global.space==AddressSpace::Immediate {
            if global.name.as_deref()!=Some("_huesl_push") || immediate.replace(handle).is_some() {
                return Err(source.error(0,"selected draw immediate identity mismatch"));
            }
        }
    }
    if slots.len()!=lowered.bindings.len() || immediate.is_some()!=!values.value_names.is_empty() {
        return Err(source.error(0,"selected draw reflection inventory mismatch"));
    }
    for name in &values.value_names {
        if !all_draw.insert(name.clone()) {return Err(source.error(0,"duplicate selected draw value identity"));}
    }

    let mut live_draw=HashSet::new();
    let mut used_values=HashSet::new();
    let mut retain_all_values=false;
    let count=lowered.bindings.len();
    for function in module.functions.iter().map(|(_,f)|f)
        .filter(|f|f.name.as_ref().is_some_and(|n|live_functions.contains(n)))
        .chain(module.entry_points.iter().map(|e|&e.function)) {
        scan(function,&resources,immediate,count,values.value_names.len(),
            &mut live_draw,&mut used_values,&mut retain_all_values);
    }
    // Independent validator summary includes transitive globals and immediate
    // byte ranges. Never omit a typed resource reflected by a selected entry.
    for index in 0..module.entry_points.len() {
        let entry=info.get_entry_point(index);
        for (&handle,name) in &resources {
            if !entry[handle].is_empty() && !live_draw.contains(name) {
                return Err(source.error(0,"selected draw global use missing from typed projection"));
            }
        }
    }
    if let Some(handle)=immediate {
        let TypeInner::Struct{members,..}=&module.types[module.global_variables[handle].ty].inner else {
            return Err(source.error(0,"selected draw immediate is not a struct"));
        };
        if members.len()!=count+values.value_names.len() {
            return Err(source.error(0,"selected draw immediate member count mismatch"));
        }
        let mut coverage=ImmediateSlots::default();
        for (index,member) in members.iter().enumerate() {
            let expected=if index<count {format!("field_{index}")} else {format!("value_{}",index-count)};
            if member.name.as_deref()!=Some(expected.as_str()) {
                return Err(source.error(0,"selected draw immediate member identity mismatch"));
            }
            if index>=count && used_values.contains(&(index-count)) {
                coverage|=ImmediateSlots::from_type(&module.types[member.ty].inner,member.offset,&module.types,module.to_ctx());
            }
        }
        // If Naga reports a whole or indirect access that cannot be localized,
        // keep every original value. Never under-bind a possibly read member.
        for index in 0..module.entry_points.len() {
            if !coverage.contains(info.get_entry_point(index).immediate_slots_used) {retain_all_values=true;}
        }
    }
    for (index,name) in values.value_names.into_iter().enumerate() {
        if retain_all_values || used_values.contains(&index) {live_draw.insert(name);}
    }
    modules::project_draw_items(source,&all_functions,&live_functions,&all_draw,&live_draw)
}

fn names(module:&Module,source:&Source)->Result<HashSet<String>,ShaderError>{
    let mut result=HashSet::new();
    for name in module.functions.iter().map(|(_,f)|f.name.as_deref())
        .chain(module.entry_points.iter().map(|e|Some(e.name.as_str()))) {
        let name=name.ok_or_else(||source.error(0,"unnamed selected draw function"))?;
        if !result.insert(name.to_owned()) {return Err(source.error(0,"duplicate selected draw function identity"));}
    }
    Ok(result)
}

// Use the original typed expression arenas of retained functions, not only
// compacted expressions: a syntactically referenced resource in a retained
// function must still exist when its unmodified source is rechecked.
fn scan(function:&Function,resources:&HashMap<Handle<GlobalVariable>,String>,
    immediate:Option<Handle<GlobalVariable>>,count:usize,value_count:usize,
    live:&mut HashSet<String>,used_values:&mut HashSet<usize>,retain_all:&mut bool){
    let mut roots=HashSet::new();
    let mut fields=HashSet::new();
    for (expr,expression) in function.expressions.iter() {
        match *expression {
            Expression::GlobalVariable(global)=>{
                if let Some(name)=resources.get(&global){live.insert(name.clone());}
                if Some(global)==immediate {roots.insert(expr);}
            }
            Expression::AccessIndex{base,index}=>{
                if let Expression::GlobalVariable(global)=function.expressions[base] {
                    if Some(global)==immediate {
                        fields.insert(base);
                        let index=index as usize;
                        if index<count || index-count>=value_count {*retain_all=true;}
                        else{used_values.insert(index-count);}
                    }
                }
            }
            _=>{}
        }
    }
    if !roots.is_subset(&fields) {*retain_all=true;}
}
