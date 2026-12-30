use std::{collections::HashMap,hint::black_box,time::Instant};
const USERS:usize=32508;
const ROUNDS:usize=3599;
fn mix(mut x:u64)->u64{x=(x^(x>>30)).wrapping_mul(13787848793156543929);x=(x^(x>>27)).wrapping_mul(10723151780598845931);x^(x>>31)}
#[inline(never)]
fn dense(v:&[u64], t:u64)->usize {v.iter().filter(|&&x|x>=t).count()}
#[inline(never)]
fn bucket(v:&HashMap<u64,u64>, t:u64)->usize {v.values().filter(|&&x|x>=t).count()}
fn main(){
 let mut map=HashMap::with_capacity(USERS);
 let mut vec=Vec::with_capacity(USERS);
 for i in 0..USERS{let key=2*i as u64+7;let value=mix(key^0x1234)%10000;map.insert(key,value);vec.push(value);}
 println!("users={} map_capacity={}",map.len(),map.capacity());
 let time_dense=||{let now=Instant::now();let mut sum=0u64;for i in 0..ROUNDS{sum+=black_box(dense(black_box(&vec),black_box((i as u64*137)%10000))) as u64;} (now.elapsed().as_nanos() as f64/ROUNDS as f64,sum)};
 let time_bucket=||{let now=Instant::now();let mut sum=0u64;for i in 0..ROUNDS{sum+=black_box(bucket(black_box(&map),black_box((i as u64*137)%10000))) as u64;} (now.elapsed().as_nanos() as f64/ROUNDS as f64,sum)};
 for t in 0..5{let ((d,a),(b,c))=if t%2==0{(time_dense(),time_bucket())}else{let x=time_bucket();let y=time_dense();(y,x)};assert_eq!(a,c);println!("trial={t} rust_dense_ns={d:.1} rust_hashmap_ns={b:.1} checksum={a}");}
}
