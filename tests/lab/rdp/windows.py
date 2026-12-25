"""A live remote desktop that moves to a window of its own and back, in the real app."""
from driver import *
import copy
exe=sys.argv[1]; l=Lab(); a=App(exe,[rdp(l.port),dict(name="Other",kind="Rdp",host="127.0.0.1",port=1,user="x")])
bad=0
def ok(what,good,note=""):
    global bad; bad+=not good; print("PASS" if good else "FAIL",what,note,flush=True)
def soon(what,f,t=12):
    try: r=until(f,what,t); ok(what,True); return r
    except AssertionError: ok(what,False,a.names()[-12:]); return None
def tabs(): return [h for h in wins(a.p.pid) if h!=a.h and win32gui.IsWindowVisible(h) and win32gui.GetWindowText(h)=="Lab desk - Signalmast Terminals"]
def own():
    """The app as seen through the window of the tab."""
    w=copy.copy(a); w.h=until(lambda:next(iter(tabs()),0),"window of the tab"); return w
def host(w): return next((k for k in kids(w.h) if win32gui.GetClassName(k)=="Static"),0)
def hole(w):
    """What is cut out of the desktop, in pixels of the window. eframe has no accessibility tree in
    windows besides the first one, so this is also how to find menus and dialogs there."""
    g=ctypes.windll.gdi32; g.CreateRectRgn.restype=wt.HANDLE; u.GetWindowRgn.argtypes=[wt.HWND,wt.HANDLE]; g.CombineRgn.argtypes=[wt.HANDLE]*3+[ctypes.c_int]; g.GetRgnBox.argtypes=[wt.HANDLE,ctypes.c_void_p]; g.DeleteObject.argtypes=[wt.HANDLE]
    h=host(w)
    if not h: return None
    _,_,x,y=win32gui.GetClientRect(h); r=g.CreateRectRgn(0,0,0,0); all_=g.CreateRectRgn(0,0,x,y); box=wt.RECT()
    kind=u.GetWindowRgn(h,r); g.CombineRgn(all_,all_,r,4); g.GetRgnBox(all_,ctypes.byref(box)); g.DeleteObject(r); g.DeleteObject(all_)
    if kind!=3: return None
    x,y=win32gui.ScreenToClient(w.h,win32gui.ClientToScreen(h,(0,0))); return box.left+x,box.top+y,box.right+x,box.bottom+y
def cut(w): return bool(hole(w))
def pt(n): return round(n*u.GetDpiForWindow(a.h)/96)
def bar(w,back=False):
    """Click More, or Move back beside it."""
    x=win32gui.GetClientRect(w.h)[2]; click(w.h,x-pt(100 if back else 30),pt(17)); time.sleep(.4)
def end(w):
    """Click the first button of the question."""
    x,_,_,y=until(lambda:hole(w),"question",5); click(w.h,x+pt(50),y-pt(30)); time.sleep(.4)
def remote(w): return w.focus()[1]=="IHWindowClass" and w.focus()[0] in kids(w.h)
def types(w,vk,what):
    d=w.desk()[0]; over(a,d,300,200); n=len(l.all("key")); key(d,vk); soon(what,lambda:len(l.all("key"))>=n+2)
def out():
    a.click("Tab Lab desk",right=True); a.click("Move to new window"); w=own(); activate(w); soon("the control is in the new window",lambda:w.desk() and not a.desk()); return w
def steady(what): ok(what,(len(l.all("tcp")),len(l.all("gone")))==before,"same connection")
try:
    login(a,l); time.sleep(1); base=len(wins(a.p.pid)); before=(len(l.all("tcp")),len(l.all("gone")))
    print("windows",base,a.stats())
    w=out(); time.sleep(1); steady("moved out"); soon("the new window has the keyboard",lambda:remote(w))
    types(w,ord("B"),"typing in the new window"); w.shot("own"); a.shot("main-without")
    n=len(l.all("layout")); r=win32gui.GetWindowRect(w.h); win32gui.SetWindowPos(w.h,0,r[0],r[1],1100,700,0x14)
    soon("the server gets the new size",lambda:len(l.all("layout"))>n); time.sleep(1); print("  ",l.all("layout")[-1:]); w.shot("own-large")
    bar(w); soon("a menu is cut out of the desktop",lambda:cut(w) and not remote(w)); w.shot("own-menu"); menu=hole(w); click(w.h,menu[0]+pt(40),pt(50))
    soon("a dialog is cut out of the desktop",lambda:hole(w) and hole(w)!=menu and hole(w)[2]-hole(w)[0]>pt(250)); w.shot("own-dialog"); key(w.h,27)
    soon("whole again",lambda:not cut(w)); d=w.desk()[0]; over(a,d,320,220); click(d,320,220); soon("a click gives the keyboard back",lambda:remote(w))
    win32gui.ShowWindow(w.h,7); time.sleep(2); steady("minimized"); win32gui.ShowWindow(w.h,4); activate(w); time.sleep(1); types(w,ord("C"),"typing after minimize")
    win32gui.ShowWindow(a.h,7); time.sleep(1); types(w,ord("D"),"typing while the main window is minimized"); win32gui.ShowWindow(a.h,4); time.sleep(.5)
    bar(w,True); soon("the control is back",lambda:a.desk() and not tabs()); activate(a); time.sleep(1); steady("moved back")
    soon("the main window has the keyboard",lambda:remote(a)); types(a,ord("E"),"typing in the main window"); a.shot("back")
    for i in range(5):
        w=out(); bar(w,True); until(lambda:a.desk() and not tabs(),"back"); activate(a); time.sleep(.3)
    steady("five more round trips"); time.sleep(1); print("windows",len(wins(a.p.pid)),a.stats())
    w=out(); win32gui.PostMessage(w.h,win32con.WM_CLOSE,0,0); soon("closing asks",lambda:cut(w)); w.shot("own-close"); key(w.h,27); time.sleep(.5); steady("cancelled")
    win32gui.PostMessage(w.h,win32con.WM_CLOSE,0,0); end(w); soon("the window is gone",lambda:not tabs()); soon("the server sees the end",lambda:len(l.all("gone"))>before[1])
    time.sleep(1); print("windows",len(wins(a.p.pid)),"before",base,a.stats()); activate(a)
    login(a,l); w=out(); time.sleep(1); n=len(l.all("gone")); child=psutil.Process(a.p.pid).children(recursive=True); print("child processes",child)
    win32gui.PostMessage(a.h,win32con.WM_CLOSE,0,0); a.click("End sessions and close",t=8)
    try: a.p.wait(15); ok("the app ends",a.p.returncode==0,a.p.returncode)
    except subprocess.TimeoutExpired: ok("the app ends",False)
    soon("the server sees the exit",lambda:len(l.all("gone"))>n) if a.p.poll() is not None else 0
    ok("no windows left",not wins(a.p.pid))
except Exception: import traceback; traceback.print_exc(); bad+=1
finally: a.close(); l.close(); print(open(a.dir+r"\err.txt").read()[-800:]); print("failed:",bad)
sys.exit(bool(bad))
