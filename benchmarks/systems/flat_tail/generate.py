"""Generate matched short-count workload projects from the checked system kernels."""
from pathlib import Path
import argparse

def main():
    args=argparse.ArgumentParser(description=__doc__)
    args.add_argument('output',type=Path)
    out=args.parse_args().output
    base=Path(__file__).resolve().parents[1]
    for name,pkg in [('u32','record_bitmask'),('u32x2','record_bitmask'),('u64','record_mask64'),('f32','inplace_integrate'),('f64','double_blend')]:
        src=base/pkg; dst=out/name;dst.mkdir(parents=True,exist_ok=True)
        for f in src.glob('*.hue'):
            s=f.read_text()
            if name=='u32x2':
                s=s.replace('a:u32,b:u32,c:u32,d:u32','a:u32,b:u32').replace('b:w.b.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle),\n    c:w.c.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle),\n    d:w.d.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle)','b:w.b.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle)')
            (dst/f.name).write_text(s)
        for f in src.glob('*.c'):
            s=f.read_text()
            needle='for(size_t n=256;n<=8192;n*= (n==256?8:4))'
            assert needle in s,f
            s=s.replace(needle,'const size_t timing_sizes[]={1,2,3,5,7,9,15,31,63,127,255,257,8191,8192};\n for(size_t z=0;z<sizeof timing_sizes/sizeof timing_sizes[0];z++){size_t n=timing_sizes[z];')
            s=s.replace('return 0;\n}\n#ifdef STANDALONE','}return 0;\n}\n#ifdef STANDALONE')
            s=s.replace('for(unsigned i=0;i<2001;i++){k(f,n);}return (ns()-t)/2001;', 'unsigned repeats=n<64?50001:2001;for(unsigned i=0;i<repeats;i++){k(f,n);}return (ns()-t)/repeats;')
            if name=='u32x2':
                s=s.replace('uint32_t a,b,c,d;','uint32_t a,b;').replace(',((x.c&keep)|set)^toggle,((x.d&keep)|set)^toggle','').replace(',~s,s*3u','').replace(',0x80000000u,0x7fffffffu','').replace('||r.c!=apply(x.c,orig.keep,orig.set,orig.toggle)||r.d!=apply(x.d,orig.keep,orig.set,orig.toggle)','')
            (dst/f.name).write_text(s)
if __name__=='__main__': main()
