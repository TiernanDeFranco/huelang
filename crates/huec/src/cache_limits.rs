//! A common proportional publication budget for all shared cache layers.
//! Default behavior and format bounds are unchanged. A configured cap
//! only limits eligible new publications, not unrelated files or old snapshots.
pub const MIB:u64=1024*1024;
pub const PROOFS:u64=16*MIB;
pub const BLOB:u64=64*MIB;
pub const C_OBJECTS:u64=32*MIB;
pub const SHADERS:u64=16*MIB;
pub const STENCILS:u64=32*MIB+32768*44+128;
pub const TOTAL:u64=PROOFS+4*BLOB+C_OBJECTS+STENCILS+SHADERS;
pub const ENV:&str="HUE_SHARED_CACHE_BUDGET_BYTES";
pub fn configured()->Result<Option<u64>,String>{
    match std::env::var_os(ENV){None=>Ok(None),Some(raw)=>{
        let s=raw.to_str().ok_or_else(||format!("{ENV} is not a byte count"))?;
        if s.is_empty()||!s.bytes().all(|b|b.is_ascii_digit()){return Err(format!("{ENV} must be a nonnegative integer byte count"));}
        s.parse::<u64>().map(Some).map_err(|_|format!("{ENV} byte count exceeds u64"))
    }}
}
pub fn allocate(default:u64,total:u64)->u64{
    let cap=total.min(TOTAL);
    ((u128::from(default)*u128::from(cap))/u128::from(TOTAL))as u64
}
pub fn limit(default:u64)->u64{configured().ok().flatten().map_or(default,|n|allocate(default,n))}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn proportional_budget_never_exceeds_total(){
        for n in [0,1,1024,8*MIB,64*MIB,TOTAL-1,TOTAL,u64::MAX]{
            let sum=allocate(PROOFS,n)+4*allocate(BLOB,n)+allocate(C_OBJECTS,n)+allocate(STENCILS,n)+allocate(SHADERS,n);
            assert!(sum<=n.min(TOTAL));assert_eq!(allocate(PROOFS,TOTAL),PROOFS);
        }
    }
}
