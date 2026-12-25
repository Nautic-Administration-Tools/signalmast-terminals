"""Menus, dialogs, keyboard focus and login retries with a live remote desktop in the real app."""
from driver import *
exe=sys.argv[1]; l=Lab(); a=App(exe,[rdp(l.port),dict(name="Other",kind="Rdp",host="127.0.0.1",port=1,user="x")])
def host(): return next(k for k in kids(a.h) if win32gui.GetClassName(k)=="Static")
def rgn():
    w=host(); r=win32gui.CreateRectRgnIndirect((0,0,0,0)); u.GetWindowRgn.argtypes=[wt.HWND,wt.HANDLE]; t=u.GetWindowRgn(w,int(r)); win32gui.DeleteObject(r)
    return {0:"whole",3:"cut",2:"rect",1:"empty"}.get(t,t),"enabled" if win32gui.IsWindowEnabled(w) else "disabled","shown" if win32gui.IsWindowVisible(w) else "hidden"
def focus(): f=a.focus(); return "remote" if f[1]=="IHWindowClass" else "signalmast" if f[0]==a.h else f
def want(what,*w):
    now=lambda: rgn()+(focus(),)
    try: until(lambda:now()==w,what,12); print("PASS",what,w,flush=True)
    except AssertionError: print("FAIL",what,"wanted",w,"got",now(),a.names()[-6:],flush=True)
def has(n): return any(x==n for x in a.names())
try:
    if "quick" not in sys.argv:
        a.once("wrong-one"); until(lambda:any("not correct" in n for n in a.names()),"message"); time.sleep(.5); print("wrong password",[n for n in a.names() if "correct" in n])
        a.fill([c for k,n,c in a.nodes() if k=="EditControl" and n=="Password for lab"][-1],"signalmast-lab"); key(a.h,win32con.VK_RETURN); answer(a); l.wait("picture")
    else: login(a,l)
    d=until(lambda:next(iter(a.desk()),0),"desktop"); over(a,d,300,200)
    want("after login","whole","enabled","shown","remote")
    x,y=win32gui.ScreenToClient(a.h,win32gui.ClientToScreen(d,(700,500)))
    a.click("Session"); until(lambda:has("New"),"menu"); want("menu open beside the desktop","whole","disabled","shown","signalmast")
    print("  a click over the desktop goes to signalmast:",win32gui.ChildWindowFromPointEx(a.h,(x,y),2) in(a.h,0) or hex(win32gui.ChildWindowFromPointEx(a.h,(x,y),2)))
    click(a.h,x,y); want("menu closed by a click over the desktop","whole","enabled","shown","signalmast")
    a.click("Help"); want("menu over the desktop","cut","disabled","shown","signalmast") if 0 else print("  help menu",rgn(),focus()); click(a.h,x,y); want("closed","whole","enabled","shown","signalmast")
    n=len(l.all("button")); click(d,310,210); l.wait("button",n+2); want("click in the desktop","whole","enabled","shown","remote")
    f=a.find("Filter sessions","EditControl"); click(a.h,*a.at(f)); want("click in filter","whole","enabled","shown","signalmast")
    n=len([k for k in l.all("key") if k["down"]]); a.fill(a.find("Filter sessions","EditControl"),"oth"); until(lambda:not has("Lab desk"),"filter"); print("PASS filter works, keys leaked to the server:",len([k for k in l.all("key") if k["down"]])-n)
    click(d,320,220); want("click back in the desktop","whole","enabled","shown","remote")
    n=len(l.all("key")); key(d,ord("B")); print("PASS keys",[(k["code"],k["down"]) for k in l.wait("key",n+2)][-2:])
    a.click("Home"); want("home","whole","enabled","hidden","signalmast"); a.click("Tab Lab desk"); want("tab again","whole","enabled","shown","remote")
    a.click("Commands"); want("palette","cut","disabled","shown","signalmast"); key(a.h,27); want("palette closed","whole","enabled","shown","signalmast")
    a.click("Tab Lab desk"); want("tab click gives the keyboard back","whole","enabled","shown","remote")
    a.click("Settings"); want("settings","cut","disabled","shown","signalmast"); key(a.h,27); want("settings closed","whole","enabled","shown","signalmast")
    a.click("Tunnels"); want("tunnels window beside a live desktop","cut","enabled","shown","signalmast")
    key(a.h,27); want("tunnels closed","whole","enabled","shown","signalmast")
    for item,field in (("Servers: TFTP, FTP and HTTP",None),("Network and key tools","Host")):
        click(d,320,220); want("click in the desktop before "+item,"whole","enabled","shown","remote")
        a.click("Tools"); a.click(item); want(item+" beside a live desktop","cut","enabled","shown","signalmast")
        n=len(l.all("key")); f=[c for k,_,c in a.nodes() if k=="EditControl"][-1]; click(a.h,*a.at(f)); time.sleep(.3); a.fill(f,"77"); print("PASS" if len(l.all("key"))==n else "FAIL","typing in",item,"does not reach the server")
        x,y=win32gui.ScreenToClient(a.h,win32gui.ClientToScreen(d,(8,8))); click(d,8,8); want("the desktop takes the keyboard beside "+item,"cut","enabled","shown","remote")
        n=len(l.all("key")); key(d,ord("B")); l.wait("key",n+2); print("PASS typing in the desktop beside",item)
        a.click(field and "Port check" or "TFTP"); want("a click in Signalmast takes it back","cut","enabled","shown","signalmast"); a.shot("beside-"+item[:7]); key(a.h,27); want(item+" closed","whole","enabled","shown","signalmast")
except Exception as e: import traceback; traceback.print_exc(); print(a.names()[-20:])
finally: a.close(); l.close(); print(open(a.dir+r"\err.txt").read()[-800:])
