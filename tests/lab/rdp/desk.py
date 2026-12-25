"""Run a program on a private desktop (or private window station) so its windows never reach the user.
desk.py [--station] program args..."""
import msvcrt, os, sys, subprocess, win32job, win32service, win32process, win32con, win32event, win32api, win32security, pywintypes
a=sys.argv[1:]; station=a[0]=='--station'
if station: a=a[1:]
ALL=0x10000000
sa=win32security.SECURITY_ATTRIBUTES(); sa.bInheritHandle=True
if station:
    old=win32service.GetProcessWindowStation()
    ws=win32service.CreateWindowStation(None,0,0x37f|0x000F0000,sa)
    ws.SetProcessWindowStation()
    name=win32service.GetUserObjectInformation(ws,win32con.UOI_NAME)+"\\"
    d=win32service.CreateDesktop("Default",0,0x000F01FF,sa)
    old.SetProcessWindowStation()
    name+="Default"
else:
    d=win32service.CreateDesktop("SignalmastRdpLab",0,0x000F01FF,sa); name="WinSta0\\SignalmastRdpLab"
si=win32process.STARTUPINFO(); si.lpDesktop=name
si.dwFlags=win32con.STARTF_USESTDHANDLES

def dup(fd):
    h=msvcrt.get_osfhandle(fd); os.set_handle_inheritable(h,True); return h
si.hStdInput=dup(0); si.hStdOutput=dup(1); si.hStdError=dup(2)
# Everything this run starts ends with it, and nothing else does.

job=win32job.CreateJobObject(None,"")
i=win32job.QueryInformationJobObject(job,win32job.JobObjectExtendedLimitInformation); i["BasicLimitInformation"]["LimitFlags"]|=win32job.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
win32job.SetInformationJobObject(job,win32job.JobObjectExtendedLimitInformation,i)
p,t,pid,_=win32process.CreateProcess(None,subprocess.list2cmdline(a),None,None,True,win32con.CREATE_SUSPENDED,None,None,si)
win32job.AssignProcessToJobObject(job,p); win32process.ResumeThread(t)
win32event.WaitForSingleObject(p,win32event.INFINITE)
win32job.TerminateJobObject(job,0)
sys.exit(win32process.GetExitCodeProcess(p))
