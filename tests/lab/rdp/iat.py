import pefile,ctypes
from ctypes import wintypes as wt
k=ctypes.windll.kernel32; k.GetModuleHandleW.restype=ctypes.c_void_p; k.GetModuleHandleW.argtypes=[wt.LPCWSTR]
def imports(dll=r"C:\Windows\System32\mstscax.dll"):
    p=pefile.PE(dll,fast_load=True); p.parse_data_directories([1,13]); r={}
    for t in getattr(p,"DIRECTORY_ENTRY_IMPORT",[])+getattr(p,"DIRECTORY_ENTRY_DELAY_IMPORT",[]):
        for i in t.imports:
            if i.name: r[i.name.decode()]=i.address-p.OPTIONAL_HEADER.ImageBase
    return r
keep=[]
def patch(name,fn,table,mod="mstscax.dll"):
    base=k.GetModuleHandleW(mod); a=base+table[name]; old=wt.DWORD(); keep.append(fn)
    assert k.VirtualProtect(ctypes.c_void_p(a),8,4,ctypes.byref(old)); ctypes.c_void_p.from_address(a).value=ctypes.cast(fn,ctypes.c_void_p).value
    k.VirtualProtect(ctypes.c_void_p(a),8,old,ctypes.byref(old))
if __name__=="__main__":
    t=imports(); print(sorted(n for n in t if any(w in n for w in("Foreground","Focus","Input","KeyState","Keyboard","Cursor","Capture","MessageSource","ExtraInfo","ActiveWindow","Hook","Pointer"))))
