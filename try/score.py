import csv,json,re,sys,difflib,collections
ref,tagf,hyp=sys.argv[1:4]
tags=json.load(open(tagf))
NUM=set("zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty thirty forty fifty sixty seventy eighty ninety hundred thousand million billion percent point dollars dollar oh".split())
FILL={"uh","um","hmm","mm","mhm","ah","er"}
def words(t):
    t=t.lower().replace("’","'").replace("&"," and ")
    t=re.sub(r"\[.*?\]|\(.*?\)|<.*?>"," ",t)
    t=re.sub(r"[-–—/]"," ",t)
    out=[]
    for w in t.split():
        w=re.sub(r"[^a-z0-9']","",w).strip("'")
        if not w or w in FILL or w in NUM or re.search(r"\d",w): continue
        out.append(w.replace("'",""))
    return out
R=[];ent=collections.defaultdict(list);surf=collections.defaultdict(list)
for row in csv.DictReader(open(ref),delimiter="|",quoting=csv.QUOTE_NONE):
    ids=re.findall(r"'(\d+)'",row["wer_tags"] or "")
    for w in words(row["token"]):
        for i in ids:
            ent[i].append(len(R)); surf[i].append(row["token"])
        R.append(w)
H=words(" ".join(s["text"] for l in open(hyp) if l.strip() for s in json.loads(l)["segments"]) if hyp.endswith("jsonl") else open(hyp).read())
# word error rate by edit distance
prev=list(range(len(H)+1))
back=[]
for i,r in enumerate(R,1):
    cur=[i];b=bytearray(len(H)+1);b[0]=1
    for j,h in enumerate(H,1):
        d=prev[j-1]+(r!=h);u=prev[j]+1;l=cur[-1]+1
        m=min(d,u,l);cur.append(m);b[j]=0 if m==d else 1 if m==u else 2
    back.append(b);prev=cur
errs=prev[-1]
ok=set();said={};i,j=len(R),len(H)
while i and j:
    b=back[i-1][j]
    if b==0:
        said[i-1]=H[j-1]
        if R[i-1]==H[j-1]: ok.add(i-1)
        i-=1;j-=1
    elif b==1: i-=1
    else: j-=1
print(f"words {len(R)} in the transcript, {len(H)} read, {errs} wrong = {100*errs/len(R):.1f}%")
NAMES={"PERSON","ORG","GPE","LOC","PRODUCT","FAC","NORP","EVENT","WORK_OF_ART"}
for kinds in [NAMES,{"PERSON"},{"ORG"},{"PRODUCT"},{"GPE","LOC"}]:
    es=[i for i in ent if tags.get(i,{}).get("entity_type") in kinds]
    bad=[i for i in es if not all(k in ok for k in ent[i])]
    print(sorted(kinds) if len(kinds)<3 else "ALL NAMES",len(es),"wrong",len(bad), f"{100*len(bad)/max(1,len(es)):.0f}%")
    if len(kinds)>3 : keep=bad
c=collections.Counter((" ".join(surf[i])," ".join(said.get(k,"-") for k in ent[i])) for i in keep)
for (a,b),n in c.most_common(40): print(n,a,"->",b)
