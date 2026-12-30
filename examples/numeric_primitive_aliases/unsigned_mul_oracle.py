import random,itertools
M=(1<<64)-1;B=1<<32;W=(1<<128)-1
def high(a,b):
    mid=(a%B)*(b%B)//B+((a%B)*(b//B))%B+((a//B)*(b%B))%B
    return (a//B)*(b//B)+((a%B)*(b//B))//B+((a//B)*(b%B))//B+mid//B
def fits(a,b):
    ah,al=a>>64,a&M;bh,bl=b>>64,b&M
    return ((ah==0 and bh==0) or (ah==0 and al<=1) or (bh==0 and bl<=1)
        or (ah==0 and al!=0 and bh<=(M-high(al,bl))//al)
        or (bh==0 and bl!=0 and ah<=(M-high(al,bl))//bl))
rng=random.Random(7331)
edge=[0,1,2,B-1,B,B+1,M-1,M,M+1,M+2,(1<<127)-1,1<<127,W-1,W]
pairs=itertools.chain(itertools.product(edge,repeat=2),((rng.getrandbits(64 if i%2==0 else 128),rng.getrandbits(128 if i%2==0 else 64)) for i in range(100000)),((rng.getrandbits(64),rng.getrandbits(64)) for _ in range(100000)))
for i,(a,b) in enumerate(pairs):
    assert high(a&M,b&M)==((a&M)*(b&M))>>64
    assert fits(a,b)==(a*b<=W),(a,b)
print(f"{i+1} exact multiplication predicates match bigint")
