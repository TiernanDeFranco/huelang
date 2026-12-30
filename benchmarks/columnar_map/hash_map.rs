use std::{collections::HashMap,time::Instant,hint::black_box};
fn main(){
 let a=Instant::now();let mut m=HashMap::<u64,u64>::new();for i in 0..65536 {m.insert(i,i);}let b=Instant::now();
 let mut total=0usize;for r in 0..1024{let t=black_box(32000+r); total+=black_box(&m).values().filter(|&&v|v>=t).count();}
 let c=Instant::now();assert_eq!(total,(0..1024).map(|r|65536-32000-r).sum::<usize>());
 println!("{}\n{}\n{}",(b-a).as_nanos(),(c-b).as_nanos(),total);
}
