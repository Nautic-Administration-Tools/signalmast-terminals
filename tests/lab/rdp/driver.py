import sys; sys.stdout.reconfigure(encoding="utf-8")
"""Drives a real Signalmast window with posted messages and UI Automation, and the lab server."""
import os, sys, json, time, shutil, subprocess, ctypes, tempfile, psutil
import win32gui, win32con, win32api, win32process, win32ui
from ctypes import wintypes as wt
ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
import uiautomation as ui
from PIL import Image
RUN=os.environ.get("SIGNALMAST_RDP_RUN") or tempfile.gettempdir()
LAB=os.environ["SIGNALMAST_RDP_LAB"]
SHOTS=os.path.join(RUN,"shots"); os.makedirs(SHOTS,exist_ok=True)
u=ctypes.windll.user32
def until(f,what,t=20):
    end=time.time()+t
    while time.time()<end:
        r=f()
        if r: return r
        time.sleep(.1)
    raise AssertionError("no "+what)
class Lab:
    n=0
    def __init__(s):
        Lab.n+=1; s.dir=tempfile.mkdtemp(prefix="lab",dir=RUN); s.path=s.dir+r"\log.jsonl"
        s.p=subprocess.Popen([LAB,s.path],stdin=subprocess.PIPE,stderr=open(s.dir+r"\err.txt","w"),text=True,encoding="utf-8")
        s.port=until(lambda:s.all("ready"),"server")[0]["port"]
    def lines(s):
        try: return [json.loads(l) for l in open(s.path,encoding="utf-8") if l.endswith("\n")]
        except FileNotFoundError: return []
    def all(s,e): return [l for l in s.lines() if l["event"]==e]
    def wait(s,e,n=1,t=20,f=lambda l:True): return until(lambda:(r:=[l for l in s.all(e) if f(l)]) and len(r)>=n and r,f"{e} x{n}",t)
    def do(s,c): s.p.stdin.write(c+"\n"); s.p.stdin.flush()
    def close(s):
        try: s.do("quit")
        except OSError: pass
        s.p.wait(10)
def wins(pid):
    r=[]
    def f(h,_):
        if win32process.GetWindowThreadProcessId(h)[1]==pid: r.append(h)
        return True
    win32gui.EnumWindows(f,None); return r
def kids(h):
    r=[]
    try: win32gui.EnumChildWindows(h,lambda c,_:r.append(c) or True,None)
    except Exception: pass
    return r
def shot(h,name):
    l,t,r,b=win32gui.GetWindowRect(h); w,hh=r-l,b-t
    dc=win32gui.GetWindowDC(h); m=win32ui.CreateDCFromHandle(dc); c=m.CreateCompatibleDC(); bmp=win32ui.CreateBitmap(); bmp.CreateCompatibleBitmap(m,w,hh); c.SelectObject(bmp)
    ok=u.PrintWindow(h,c.GetSafeHdc(),2)
    im=Image.frombuffer("RGB",(w,hh),bmp.GetBitmapBits(True),"raw","BGRX",0,1)
    win32gui.DeleteObject(bmp.GetHandle()); c.DeleteDC(); m.DeleteDC(); win32gui.ReleaseDC(h,dc)
    if name: im.save(f"{SHOTS}\\{name}.png")
    return im
def lp(x,y): return (y&0xffff)<<16|(x&0xffff)
def click(h,x,y,n=1,right=False):
    d,up,k=(win32con.WM_RBUTTONDOWN,win32con.WM_RBUTTONUP,2) if right else (win32con.WM_LBUTTONDOWN,win32con.WM_LBUTTONUP,1)
    # Back to back: winit gets WM_MOUSELEAVE after a move, because the real pointer is elsewhere.
    win32gui.PostMessage(h,win32con.WM_MOUSEMOVE,0,lp(x,y)); time.sleep(.12)
    # Windows asks this before every real click.
    win32gui.SendMessage(h,win32con.WM_MOUSEACTIVATE,win32gui.GetAncestor(h,2),1|d<<16)
    for _ in range(n):
        win32gui.PostMessage(h,d,k,lp(x,y)); time.sleep(.05); win32gui.PostMessage(h,up,0,lp(x,y)); time.sleep(.05)
def key(h,vk,up=True,down=True):
    sc=win32api.MapVirtualKey(vk,0)
    if down: win32gui.PostMessage(h,win32con.WM_KEYDOWN,vk,1|sc<<16)
    if up: time.sleep(.06); win32gui.PostMessage(h,win32con.WM_KEYUP,vk,1|sc<<16|3<<30)
def typed(h,text,gap=.04):
    for c in text:
        key(h,win32api.VkKeyScan(c)&0xff); time.sleep(gap)
class GTI(ctypes.Structure): _fields_=[("n",wt.DWORD),("flags",wt.DWORD),("active",wt.HWND),("focus",wt.HWND),("capture",wt.HWND),("menu",wt.HWND),("move",wt.HWND),("caret",wt.HWND),("r",wt.RECT)]
class App:
    def __init__(s,exe,sessions,env={},size=None):
        s.dir=tempfile.mkdtemp(prefix="app",dir=RUN); s.exe=shutil.copy(exe,s.dir+r"\signalmast-term.exe")
        json.dump(sessions,open(s.dir+r"\sessions.json","w"))
        e={k:v for k,v in os.environ.items() if not k.startswith("SIGNALMAST")}; e.update(env)
        s.p=subprocess.Popen([s.exe],env=e,cwd=s.dir,stderr=open(s.dir+r"\err.txt","w"))
        s.h=until(lambda:next((h for h in wins(s.p.pid) if win32gui.GetWindowText(h).startswith("Signalmast") and win32gui.IsWindowVisible(h)),0),"window",40)
        s.ps=psutil.Process(s.p.pid); s.tid=win32process.GetWindowThreadProcessId(s.h)[0]; time.sleep(1); s.root=ui.ControlFromHandle(s.h); stay(s)
    def info(s):
        g=GTI(); g.n=ctypes.sizeof(g); u.GetGUIThreadInfo(s.tid,ctypes.byref(g)); return g
    def focus(s):
        f=s.info().focus; return (f,win32gui.GetClassName(f)) if f else (0,"")
    def nodes(s,depth=30):
        out=[]
        for c,d in ui.WalkControl(ui.ControlFromHandle(s.h),includeTop=False,maxDepth=depth):
            try: out.append((c.ControlTypeName,c.Name,c))
            except Exception: pass
        return out
    def find(s,name,kind=None,t=10,nth=0):
        def f():
            r=[c for k,n,c in s.nodes() if (n==name or n.startswith(name+"\x00")) and (kind is None or k==kind)]
            return r[nth] if len(r)>nth else None
        return until(f,f"control {name!r}",t)
    def at(s,c):
        r=c.BoundingRectangle; return win32gui.ScreenToClient(s.h,((r.left+r.right)//2,(r.top+r.bottom)//2))
    def click(s,name,kind=None,n=1,right=False,t=10,nth=0):
        x,y=s.at(s.find(name,kind,t,nth)); click(s.h,x,y,n,right); time.sleep(.3)
    def names(s): return [n for k,n,c in s.nodes() if n]
    def fill(s,f,text):
        """Type into field f, which has the focus. A key-up before the character was made loses it, so wait."""
        size=lambda: len(f.GetValuePattern().Value)
        n0=size()
        for i,c in enumerate(text,1):
            vk=win32api.VkKeyScan(c)&0xff; key(s.h,vk,up=False); until(lambda:size()>=n0+i,f"character {i} in the field",10); key(s.h,vk,down=False)
        assert size()==n0+len(text)
    def once(s,pw,name="Lab desk"):
        def press(what,then,**k):
            for i in range(4):
                s.click(what,**k)
                try: return s.find(then,t=4)
                except AssertionError: pass
            raise AssertionError(f"{what} did not lead to {then}")
        press(name,"Edit",right=True); press("Edit","Connect with password…"); press("Connect with password…","Session password"); time.sleep(.4)
        r=s.nodes(); at=[i for i,(k,n,c) in enumerate(r) if n=="Session password"][-1]
        f=next(c for k,n,c in r[at:] if k=="EditControl")
        click(s.h,*s.at(f)); time.sleep(.5); s.fill(f,pw);
        s.click("Connect once")
    def shot(s,name): return shot(s.h,name)
    def dialogs(s): return [h for h in wins(s.p.pid) if h!=s.h and win32gui.IsWindowVisible(h) and win32gui.GetWindowText(h)]
    def desk(s):
        """The innermost RDP input window."""
        return [k for k in kids(s.h) if win32gui.GetClassName(k)=="IHWindowClass"]
    def stats(s): return dict(threads=s.ps.num_threads(),handles=s.ps.num_handles(),gdi=u.GetGuiResources(int(s.hp()),0),user=u.GetGuiResources(int(s.hp()),1),mb=s.ps.memory_info().private>>20,windows=len(wins(s.p.pid))+len(kids(s.h)))
    def hp(s):
        if not hasattr(s,"_h"): s._h=win32api.OpenProcess(0x400|0x10,0,s.p.pid)
        return s._h
    def close(s):
        if s.p.poll() is None:
            s.p.kill(); s.p.wait(10)
def rdp(port,name="Lab desk",**k): return dict(dict(name=name,kind="Rdp",host="127.0.0.1",port=port,user="lab",rdp_clipboard=False),**k)
def tree(h,d=0):
    for k in [h]+kids(h): print("  ",hex(k),win32gui.GetClassName(k),repr(win32gui.GetWindowText(k)),win32gui.GetWindowRect(k),"vis" if win32gui.IsWindowVisible(k) else "hid")
def login(a,l,pw="signalmast-lab"):
    n=len(l.all("picture")); a.once(pw)
    try: answer(a)
    except AssertionError: print("no warning; signalmast shows",a.names()[-14:],[(win32gui.GetClassName(h),win32gui.GetWindowText(h)) for h in wins(a.p.pid) if win32gui.IsWindowVisible(h)]); raise
    l.wait("picture",n+1); time.sleep(1.5); return a.desk()[0]
def answer(a,yes=True,t=15):
    """Answer the certificate warning. Never ticks the 'do not ask again' box."""
    h=until(lambda:next((h for h in a.dialogs() if win32gui.GetClassName(h)=="#32770"),0),"certificate warning",t) if t else 0
    b=next(c for c,_ in ui.WalkControl(ui.ControlFromHandle(h),maxDepth=12) if c.AutomationId==("14004" if yes else "14003"))
    b.GetInvokePattern().Invoke(); time.sleep(.8); activate(a); return h
def status(a): 
    n=a.names(); return [x for x in n if x.startswith("Connected") or x in("Connecting…","Connection lost. Reconnecting…","Remote desktop disconnected","Not connected") or "(code" in x]
def cursor(a,x,y):
    """GetCursorPos fails on a private desktop and the control then ignores all input. Answer it with
    screen position x,y, for the control only, in the memory of our own test process."""
    import iat,struct; k=iat.k; H=ctypes.c_void_p
    if not hasattr(a,"cur"):
        import win32process as wp
        base=next(m for m in wp.EnumProcessModules(a.op()) if wp.GetModuleFileNameEx(a.op(),m).lower().endswith("mstscax.dll"))
        k.VirtualAllocEx.restype=H; a.cur=k.VirtualAllocEx(H(int(a.op())),None,4096,0x3000,0x40); slot=base+iat.imports()["GetCursorPos"]
    code=b"\xc7\x01"+struct.pack("<i",x)+b"\xc7\x41\x04"+struct.pack("<i",y)+b"\xb8\x01\0\0\0\xc3"
    def w(at,b):
        old=wt.DWORD(); assert k.VirtualProtectEx(H(int(a.op())),H(at),len(b),0x40,ctypes.byref(old)); assert k.WriteProcessMemory(H(int(a.op())),H(at),b,len(b),None)
    w(a.cur,code)
    if not hasattr(a,"patched"): a.patched=1; w(slot,struct.pack("<Q",a.cur))
def stay(a):
    """No WM_MOUSELEAVE: the real pointer is elsewhere, so Windows sends one after every posted move."""
    import iat,win32process as wp; H=ctypes.c_void_p; k=iat.k; k.VirtualAllocEx.restype=H; o=H(int(a.op()))
    base=next(m for m in wp.EnumProcessModules(a.op()) if wp.GetModuleFileNameEx(a.op(),m).lower().endswith("signalmast-term.exe"))
    code=b"\xb8\x01\0\0\0\xc3"; at=k.VirtualAllocEx(o,None,4096,0x3000,0x40); assert k.WriteProcessMemory(o,H(at),code,len(code),None)
    slot=base+iat.imports(a.exe)["TrackMouseEvent"]; old=wt.DWORD(); b=at.to_bytes(8,"little")
    assert k.VirtualProtectEx(o,H(slot),8,4,ctypes.byref(old)); assert k.WriteProcessMemory(o,H(slot),b,8,None)
def op(s):
    if not hasattr(s,"_o"): s._o=win32api.OpenProcess(0x1F0FFF,0,s.p.pid)
    return s._o
App.op=op
def over(a,d,x,y): cursor(a,*win32gui.ClientToScreen(d,(x,y)))

def activate(a):
    """A real desktop activates the owner when a dialog closes. A private one has no foreground."""
    me=win32api.GetCurrentThreadId(); u.AttachThreadInput(me,a.tid,True); u.SetActiveWindow(wt.HWND(a.h)); u.AttachThreadInput(me,a.tid,False)

def picture(a,name):
    """The remote picture of the control in front."""
    for h in kids(a.h):
        if win32gui.GetClassName(h)=="OPWindowClass" and win32gui.IsWindowVisible(h): return shot0(h,name)
def shot0(h,name):
    l,t,r,b=win32gui.GetWindowRect(h); w,hh=r-l,b-t
    dc=win32gui.GetWindowDC(h); m=win32ui.CreateDCFromHandle(dc); c=m.CreateCompatibleDC(); bm=win32ui.CreateBitmap(); bm.CreateCompatibleBitmap(m,w,hh); c.SelectObject(bm); u.PrintWindow(h,c.GetSafeHdc(),0)
    im=Image.frombuffer("RGB",(w,hh),bm.GetBitmapBits(True),"raw","BGRX",0,1); win32gui.DeleteObject(bm.GetHandle()); c.DeleteDC(); m.DeleteDC(); win32gui.ReleaseDC(h,dc); im.save(f"{SHOTS}\\{name}.png"); return im
