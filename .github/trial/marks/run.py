import subprocess,time,sys,os,re,shutil
here=os.path.dirname(os.path.abspath(__file__)); page=here+'/p.html'
def cpu():
    r={}
    for l in subprocess.run(['ps','-axo','pid=,time=,comm='],capture_output=True,text=True).stdout.splitlines():
        p,t,c=l.split(None,2); m,s=t.rsplit(':',1); h=m.split(':'); r[p]=(sum(int(x)*60**(i+1) for i,x in enumerate(reversed(h)))+float(s),os.path.basename(c))
    return r
def group(c):
    for k in ('WebContent','WebKit.GPU','WindowServer','Google Chrome','webview'):
        if k in c: return k
def once(cmd,label,secs=12):
    p=subprocess.Popen(cmd,stderr=subprocess.PIPE,stdout=subprocess.DEVNULL,text=True); time.sleep(7)
    a=cpu(); time.sleep(secs); b=cpu(); p.terminate()
    try: e=p.communicate(timeout=5)[1]
    except subprocess.TimeoutExpired: p.kill(); e=p.communicate()[1]
    s={}
    for q,(t,c) in b.items():
        k=group(c)
        if k: s[k]=s.get(k,0)+t-a.get(q,(0,''))[0]
    print(f'MARKS {label:22}',' '.join(f'{k} {100*v/secs:.1f}%' for k,v in sorted(s.items())),'|',' '.join(re.findall('hidden .*',e or ''))[:60],flush=True); time.sleep(1)
C='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
for again in range(2):
    for q in ('still,6','turn,1','turn,6','s32,6','s16,6'):
        once([here+'/webview',page,q],'webkit '+q)
        d=f'/tmp/chrome-{again}-{q}'
        if os.path.exists(C): once([C,'--user-data-dir='+d,'--no-first-run','--no-default-browser-check','--window-size=1100,700','--app=file://'+page+'?'+q],'chrome '+q)
