exec(open('sweep3.py').read().split("e={i:rule(i)")[0])
def tie(i,k,lo,hi):
    b=rs[i]
    if lo<=b<hi or lo<=b*2<hi:
        r=rows[i][k]
        c=[b,b/2,b*2]
        return min(c,key=lambda x:abs(np.log(x/r)))
    return b
for k in ('dt','sq','ess','mm'):
  for lo,hi in ((130,170),(140,170),(130,180),(120,200),(0,999)):
    S=[i for i in ids if cons(i,k)]
    e={i:tie(i,k,lo,hi) for i in S}
    f=lambda S2,e: sum(near(e[i],cons(i,k)) for i in S2)/len(S2)*100
    T=[i for i in S if i not in test]; X=[i for i in S if i in test]
    print(k,lo,hi,'tie tune %.1f test %.1f | rust %.1f %.1f'%(f(T,e),f(X,e),f(T,rs),f(X,rs)))
