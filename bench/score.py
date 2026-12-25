"""Word errors: said.json heard.jsonl"""
import json, re, sys
ones="zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split()
tens="_ _ twenty thirty forty fifty sixty seventy eighty ninety".split()
def num(n):
    if n<20: return ones[n]
    if n<100: return tens[n//10]+(" "+ones[n%10] if n%10 else "")
    if n<1000: return ones[n//100]+" hundred"+(" "+num(n%100) if n%100 else "")
    if n<1000000: return num(n//1000)+" thousand"+(" "+num(n%1000) if n%1000 else "")
    return str(n)
same={"mr":"mister","mrs":"missus","dr":"doctor","st":"saint"}
def norm(t):
    t=re.sub(r"(\d),(\d)",r"\1\2",t.lower()).replace("’","'").replace("-"," ").replace("'","")
    t=re.sub(r"\d+",lambda m:" "+num(int(m[0]))+" ",t)
    w=re.sub(r"[^a-z ]"," ",t).split()
    return [same.get(x,x) for x in w]
said=norm(json.load(open(sys.argv[1])))
heard=norm(" ".join(s["text"] for l in open(sys.argv[2]) for s in json.loads(l)["segments"]))
prev=[(j,0,j,0) for j in range(len(heard)+1)]   # cost, deleted, inserted, substituted
for i,a in enumerate(said,1):
    cur=[(i,i,0,0)]
    for j,b in enumerate(heard,1):
        if a==b: cur.append(prev[j-1]); continue
        s,d,n=prev[j-1],prev[j],cur[-1]
        m=min(s[0],d[0],n[0])
        cur.append((m+1,s[1],s[2],s[3]+1) if s[0]==m else (m+1,d[1]+1,d[2],d[3]) if d[0]==m else (m+1,n[1],n[2]+1,n[3]))
    prev=cur
c,d,n,s=prev[-1]
print(f"  {c/len(said):.1%} of {len(said)} words wrong: {s} misheard, {d} missed, {n} added")
