use hue::{Session,Settings};
use std::{env,path::PathBuf,time::Instant};
fn same(a:&hue::Check,b:&hue::Check){
    assert_eq!(a.summaries,b.summaries);
    assert_eq!(a.diagnostics,b.diagnostics);
    assert_eq!(a.inferred_contracts,b.inferred_contracts);
    assert_eq!(a.inferred_requirements,b.inferred_requirements);
    assert_eq!(a.reports.len(),b.reports.len());
    for (x,y) in a.reports.iter().zip(&b.reports){
        assert_eq!(format!("{x:?}"),format!("{y:?}"));
    }
}
fn main(){
    let root=PathBuf::from(env::args_os().nth(1).expect("project root"));
    let paths=[root.join("a/main.hue"),root.join("b/main.hue")];
    let settings=Settings::default();
    let mut session=Session::default();
    session.set_verification_jobs(8);
    let first=session.check(&paths[0],settings);
    assert!(first.diagnostics.is_empty(),"{:#?}",first.diagnostics);
    assert!(first.std_cache.misses>4000,"{}",first.std_cache.misses);
    let expected=first.std_cache.misses;
    let clean=[Session::one_shot().check(&paths[0],settings),Session::one_shot().check(&paths[1],settings)];
    same(&first,&clean[0]);
    let warm=session.check(&paths[1],settings);
    assert_eq!(warm.std_portable_hits,expected);
    same(&warm,&clean[1]);
    println!("sample,variant,wall_ms,cache_ms,verify_ms,type_ms,resolve_ms,portable_hits");
    for i in 0..18{
        let v=i%2;
        let tick=Instant::now();
        let result=session.check(&paths[v],settings);
        let wall=tick.elapsed().as_secs_f64()*1000.;
        assert_eq!(result.std_portable_hits,expected,"sample {i}");
        assert_eq!(result.std_cache.misses,0);
        assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
        if i<2 { same(&result,&clean[v]); }
        println!("{i},{v},{wall:.6},{:.6},{:.6},{:.6},{:.6},{}",result.timings.cache.as_secs_f64()*1000.,result.timings.verify.as_secs_f64()*1000.,result.timings.types.as_secs_f64()*1000.,result.timings.resolve.as_secs_f64()*1000.,result.std_portable_hits);
    }
}
