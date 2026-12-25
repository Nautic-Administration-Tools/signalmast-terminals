"""Save what an X server itself has on its screen: python3 xgrab.py :42 out.ppm"""
import sys
from PIL import ImageGrab

ImageGrab.grab(xdisplay=sys.argv[1]).convert("RGB").save(sys.argv[2])
