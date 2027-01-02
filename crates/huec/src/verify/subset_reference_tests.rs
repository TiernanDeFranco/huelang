use super::*;
fn ty(name:&str)->Type{
    let mk=|name:&str,ty|crate::ir::RecordField{name:name.into(),ty,visibility:crate::syntax::Visibility::Export,forward:false};
    let fields=vec![mk("<discriminant>",Type::I32),mk("first",Type::I32),mk("third",Type::I32)];
    let private_layout=crate::layout::sum(&fields);
    let record=crate::ir::Record::new(crate::ir::RecordDefinition{
        module:0,name:name.into(),invariants:vec![],prefix:None,fields,unit_enum:false,
        enum_payloads:Some(vec![Some(1),None,Some(2),None]),enum_variant:None,
        type_args:vec![],tuple:false,scheduled_task:false,c_layout:None,private_layout,minimum_align:None,cost:3,
    });
    Type::Record(std::sync::Arc::new(record.with_enum_subset(crate::ir::EnumSubset{
        mask:0b0101,names:vec!["First".into(),"Third".into()]
    })))
}
fn value(n:i128)->Value{Value::Record(vec![Value::Int(Number::exact(n)),Value::Int(Number::exact(7)),Value::Unit])}
#[test]
fn actual_membership_not_nominal_interval_or_same_layout(){
    let ty=ty("a");let wrong=self::ty("b");let mut state=State::new(0);
    let root=state.allocate(Span::default(),Contents::Live(value(0)));
    let place=Place::root(root);
    assert!(!subset_reference_root(&state,&place,&ty));
    assert!(register_subset_reference_root(&mut state,root,&ty));
    assert!(subset_reference_root(&state,&place,&ty));
    assert!(!register_subset_reference_root(&mut state,root,&wrong));
    assert!(!subset_reference_root(&state,&place,&wrong));
    for tag in [1,3]{
        state.roots[root].contents=Contents::Live(value(tag));
        assert!(!subset_reference_root(&state,&place,&ty));
    }
    state.roots[root].contents=Contents::Live(Value::Record(vec![Value::Unit]));
    assert!(!subset_reference_root(&state,&place,&ty));
    state.roots[root].contents=Contents::Live(Value::Record(vec![Value::Unit,Value::Unit,Value::Unit]));
    assert!(!subset_reference_root(&state,&place,&ty));
    state.roots[root].contents=Contents::Invalid(Span::default(),"ended");
    assert!(!subset_reference_root(&state,&place,&ty));
}
#[test]
fn typed_entry_seed_and_root_compaction_preserve_exact_noncontiguous_domain(){
    let ty=ty("a");let mut state=State::new(1);
    state.allocate(Span::default(),Contents::Live(Value::Unit)); // dead identity
    let mut v=unknown(&ty).unwrap();
    state.track_number(Span::default(),&mut v);
    let root=state.allocate(Span::default(),Contents::Live(v.clone()));
    assert!(register_subset_reference_root(&mut state,root,&ty));
    assert!(!subset_reference_root(&state,&Place::root(root),&ty)); // interval 0..2 includes tag1
    assert!(seed_copy_subset_entry(&mut state,&ty,&mut v,Span::default()));
    state.roots[root].contents=Contents::Live(v);state.locals[0]=Some(root);
    assert!(subset_reference_root(&state,&Place::root(root),&ty));
    state.compact();let root=state.locals[0].unwrap();
    assert!(subset_reference_root(&state,&Place::root(root),&ty));
    let mut projected=Place::root(root);projected.selectors.push(Selector::at(1));
    assert!(!subset_reference_root(&state,&projected,&ty));
    state.locals[0]=None;state.compact();assert!(state.subset_ref_roots.is_none());
}
