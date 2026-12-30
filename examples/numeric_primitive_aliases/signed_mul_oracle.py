import itertools,random
W=1<<128; H=1<<63; M=(1<<64)-1;L=-(1<<127);U=(1<<127)-1
def fits(a,b):
    ahi,alo=(a%W)>>64,a&M
    bhi,blo=(b%W)>>64,b&M
    sa,sb=ahi//H,bhi//H
    za,zb=(M-alo)//M,(M-blo)//M
    ma,mb=(-sa)&M,(-sb)&M
    ah=((ahi^ma)+sa*za)&M;bh=((bhi^mb)+sb*zb)&M
    al=((alo^ma)+sa)&M;bl=((blo^mb)+sb)&M
    assert (ah<<64|al)==abs(a)
    assert (bh<<64|bl)==abs(b)
    low=(al*bl)&M;high=(al*bl)>>64
    limit=H-1+((sa+sb)%2)*((M-low)//M)
    return high<=limit and ((ah==0 and bh==0) or (ah==0 and al==0) or (bh==0 and bl==0)
        or (ah==0 and al!=0 and bh<=(limit-high)//al)
        or (bh==0 and bl!=0 and ah<=(limit-high)//bl))
rng=random.Random(8701)
edge=[L,L+1,-(1<<126),-(1<<65),-(1<<64)-1,-(1<<64),-H,-H+1,-2,-1,0,1,2,H-1,H,H+1,(1<<64)-1,1<<64,1<<126,U-1,U]
pairs=itertools.chain(itertools.product(edge,repeat=2),((rng.randrange(L,U+1),rng.randrange(-H,H)) for _ in range(100000)),((rng.randrange(-H,H),rng.randrange(-H,H)) for _ in range(100000)))
for i,(a,b) in enumerate(pairs):
    assert fits(a,b)==(L<=a*b<=U),(a,b)
print(f"{i+1} signed multiplication predicates match bigint")
