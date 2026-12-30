//! Exact decimal-to-binary storage conversion. Big integers exist only in
//! the host compiler, never in the generated Hue program.
use num_bigint::BigUint;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Binary { exponent: u32, fraction: u32, finite_only: bool },
    Normalized { bits: u32, signed: bool },
}

fn rational(text: &str) -> Result<(BigUint, BigUint), &'static str> {
    let (mantissa, exp) = text.split_once(['e','E']).unwrap_or((text,"0"));
    let (whole, fraction)=mantissa.split_once('.').unwrap_or((mantissa,""));
    let digits=format!("{whole}{fraction}");
    if digits.len()>20000 { return Err("decimal literal exceeds the 20000-digit compiler limit"); }
    let mut n=BigUint::parse_bytes(digits.as_bytes(),10).ok_or("invalid decimal literal")?;
    if n.bits()==0 { return Ok((n,1u32.into())); }
    let exponent=exp.parse::<i32>().unwrap_or_else(|_|if exp.starts_with('-'){i32::MIN}else{i32::MAX});
    let power=exponent.saturating_sub(fraction.len() as i32);
    // Fixed bounds avoid adversarial giant compile-time allocation. All
    // supported finite IEEE binary128 values fit far inside these bounds.
    if power>20000 { return Err("floating literal does not fit its type"); }
    if power < -40000 { return Ok((0u32.into(),1u32.into())); }
    let mut d=BigUint::from(1u32);
    if power>=0 {n*=BigUint::from(10u32).pow(power as u32);}
    else {d=BigUint::from(10u32).pow((-power) as u32);}
    Ok((n,d))
}
fn rounded(n: BigUint, d: &BigUint)->BigUint{
    let q=&n/d;let r=n%d;let twice=r<<1usize;
    if twice>*d || (twice==*d && q.bit(0)){q+1u32}else{q}
}
fn to_u128(value:&BigUint)->Option<u128>{
    let limbs=value.to_u64_digits();
    if limbs.len()>2{return None;}
    Some(u128::from(*limbs.first().unwrap_or(&0))|u128::from(*limbs.get(1).unwrap_or(&0))<<64)
}

pub(super) fn encode(text:&str,negative:bool,format:Format)->Result<u128,&'static str>{
    let (n,d)=rational(text)?;
    match format{
        Format::Normalized{bits,signed}=>{
            if n>d || (negative&&!signed&&n.bits()!=0){return Err("normalized literal is outside its representable domain");}
            let scale=(1u32<<(bits-u32::from(signed)))-1;
            to_u128(&rounded(n*scale,&d)).ok_or("normalized literal does not fit")
        }
        Format::Binary{exponent,fraction,finite_only}=>{
            let sign=u128::from(negative)<<(exponent+fraction);
            if n.bits()==0{return Ok(sign);}
            let bias=(1i32<<(exponent-1))-1;
            let max_exp=(1u128<<exponent)-1;
            let mut e=n.bits() as i32-d.bits() as i32;
            if if e>=0 {n < (&d << e as usize)} else {(&n << (-e) as usize) < d}{e-=1;}
            let min_exp=1-bias;
            let max_normal=(max_exp as i32)-bias-i32::from(!finite_only);
            if e>max_normal{return Err("floating literal does not fit its type");}
            let shift=fraction as i32-e.max(min_exp);
            let (numerator,denominator)=if shift>=0 {(n<<shift as usize,d)}else{(n,d<<(-shift) as usize)};
            let significand=to_u128(&rounded(numerator,&denominator)).ok_or("floating literal does not fit its type")?;
            let hidden=1u128<<fraction;
            if e<min_exp {
                return Ok(sign|significand); // rounded subnormal may become smallest normal
            }
            let mut sig=significand;
            if sig>=hidden*2 {sig>>=1;e+=1;}
            let exp=(e+bias) as u128;
            if exp>max_exp || (!finite_only&&exp==max_exp) || (finite_only&&exp==max_exp&&sig-hidden==hidden-1){
                return Err("floating literal does not fit its type");
            }
            Ok(sign|(exp<<fraction)|(sig-hidden))
        }
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn exact_rounding(){
        let f16=Format::Binary{exponent:5,fraction:10,finite_only:false};
        assert_eq!(encode("1.00048828125",false,f16),Ok(15360));
        assert_eq!(encode("1.000488281250000000000000000001",false,f16),Ok(15361));
        assert_eq!(encode("0.0000000298023223876953125",false,f16),Ok(0));
        assert_eq!(encode("0.000000029802322387695312500000001",false,f16),Ok(1));
        let quad=Format::Binary{exponent:15,fraction:112,finite_only:false};
        assert_eq!(encode("1.0000000000000000000000000000000002",false,quad),Ok((16383u128<<112)|1));
        assert!(encode("1e4932",false,quad).is_ok());assert!(encode("1e4933",false,quad).is_err());
        assert_eq!(encode("1e-6000",true,quad),Ok(1u128<<127));
        assert_eq!(encode("0.5",false,Format::Normalized{bits:8,signed:false}),Ok(128));
        assert!(encode("1.0000000000000000000000001",false,Format::Normalized{bits:8,signed:false}).is_err());
    }
}
