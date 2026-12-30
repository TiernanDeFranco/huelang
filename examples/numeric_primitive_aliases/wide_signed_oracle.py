import random,itertools
H=1<<63; M=(1<<64)-1; W=1<<128; L=-(1<<127); U=(1<<127)-1
rng=random.Random(88)
def limbs(a):
    a%=W
    return a>>64,a&M
def add_ok(a,b):
    ah,al=limbs(a);bh,bl=limbs(b)
    return (ah<H<=bh or bh<H<=ah or (ah<H and bh<H and ah<=H-1-bh and (al<=M-bl or ah<H-1-bh)) or (ah>=H and bh>=H and (ah-H>=M-bh+1 or (ah-H>=M-bh and al>M-bl))))
def sub_ok(a,b):
    ah,al=limbs(a);bh,bl=limbs(b)
    return ((ah<H and bh<H) or (ah>=H and bh>=H) or (ah<H and bh>=H and ah<=H-1-(M-bh) and (al<bl or ah<H-1-(M-bh))) or (ah>=H and bh<H and ah-H>=bh and (al>=bl or ah-H>bh)))
edges=[L,L+1,L+M,L+M+1,-(1<<64)-1,-(1<<64),-H,-1,0,1,H-1,H,M,M+1,U-M-1,U-M,U-1,U]
pairs=itertools.chain(itertools.product(edges,repeat=2),((rng.randrange(L,U+1),rng.randrange(L,U+1)) for _ in range(200000)))
for i,(a,b) in enumerate(pairs):
    assert add_ok(a,b)==(L<=a+b<=U),(a,b,"add")
    assert sub_ok(a,b)==(L<=a-b<=U),(a,b,"sub")
print(f"{i+1} operand pairs, add and subtract predicates exact")
