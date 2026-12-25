"""LibriSpeech test-clean into talks of about 30 s, 5 min and 45 min, with what was said."""
import glob, json, os, subprocess, sys
src, out, apple = sys.argv[1], sys.argv[2], sys.argv[3] == "apple"
os.makedirs(out, exist_ok=True)
words, by = {}, {}
for t in glob.glob(f"{src}/**/*.trans.txt", recursive=True):
    for line in open(t):
        k, w = line.strip().split(" ", 1); words[k] = w
for f in sorted(glob.glob(f"{src}/**/*.flac", recursive=True)):
    by.setdefault(f.split("/")[-3], []).append(f)
speakers = sorted(by)
def pcm(f): return subprocess.run(["ffmpeg","-v","error","-i",f,"-f","s16le","-ar","16000","-ac","1","-"],capture_output=True,check=True).stdout
def talk(name, seconds, turns):
    """`turns` utterances from each speaker in turn, 0.6 s of quiet between them."""
    data, said, n = bytearray(), [], 0
    order = [f for r in range(100) for s in speakers for f in by[s][r*turns:(r+1)*turns]]
    for f in order:
        if len(data) >= seconds*32000: break
        data += pcm(f) + b"\0"*19200
        said.append(words[os.path.basename(f)[:-5]])
    raw, wav, m4a = f"{out}/{name}.raw", f"{out}/{name}.wav", f"{out}/{name}.m4a"
    open(raw,"wb").write(data)
    subprocess.run(["ffmpeg","-v","error","-y","-f","s16le","-ar","16000","-ac","1","-i",raw,"-ar","48000",wav],check=True)
    if apple: subprocess.run(["afconvert","-f","m4af","-d","aac","-b","64000",wav,m4a],check=True)
    else: subprocess.run(["ffmpeg","-v","error","-y","-i",wav,"-c:a","aac","-b:a","64k",m4a],check=True)
    os.remove(raw); os.remove(wav)
    json.dump(" ".join(said), open(f"{out}/{name}.json","w"))
    b, at, boxes = open(m4a,"rb").read(), 0, []
    while at+8 <= len(b):
        size = int.from_bytes(b[at:at+4],"big"); boxes.append((b[at+4:at+8].decode("latin1"), size))
        if size == 1: size = int.from_bytes(b[at+8:at+16],"big")
        at += max(size,8)
    print(name, round(len(data)/32000,1), "s", len(" ".join(said).split()), "words", boxes, flush=True)
talk("30s", 30, 1); talk("5min", 300, 2); talk("45min", 2700, 5)
