"""Regenerate reference packets and pixels using Pillow's OpenJPEG codec."""
from pathlib import Path
from PIL import Image, features

print(features.version("jpg_2000"))
for name, mode, w,h,r,block,mct,irr,rate in [
    ("color.jp2","RGB",73,39,6,8,1,False,0),
    ("plain.j2k","RGB",37,19,1,8,0,False,0),
    ("ict.jp2","RGB",65,41,5,8,1,True,0),
    ("rate.j2k","L",93,37,4,8,0,True,5),
    ("deep.j2k","L",131,129,8,32,0,False,0),
]:
    path=Path(__file__).with_name(name)
    pixels=bytes(128 if x<24 and y<17 else (x*31+y*43+c*79+x*y*(c+1))%256
        for y in range(h) for x in range(w) for c in range(len(mode)))
    options=dict(quality_mode="rates",quality_layers=[rate]) if rate else {}
    Image.frombytes(mode,(w,h),pixels).save(path,num_resolutions=r,codeblock_size=(block,block),
        mct=mct,irreversible=irr,**options)
    decoded=Image.open(path).tobytes()
    if irr:
        path.with_suffix(".pixels").write_bytes(decoded)
    else:
        assert decoded==pixels
