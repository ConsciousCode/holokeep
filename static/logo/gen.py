# Draws the logos into the current folder: python3 -I gen.py (needs inkscape and the C059 font).
import subprocess
import math
INK='#17151f'; SCALE='#4b4468'; BELLY='#8d7fb8'; AMBER='#ffb02e'; GLOW='#ffe08a'; PAPER='#f4efe4'; TEAL='#2f9c95'

def catmull(pts, n=24):
    out=[]
    P=[pts[0]]+pts+[pts[-1]]
    for i in range(1,len(P)-2):
        p0,p1,p2,p3=P[i-1:i+3]
        for k in range(n):
            t=k/n
            out.append(tuple(0.5*(2*p1[j]+(-p0[j]+p2[j])*t+(2*p0[j]-5*p1[j]+4*p2[j]-p3[j])*t*t+(-p0[j]+3*p1[j]-3*p2[j]+p3[j])*t**3) for j in range(2)))
    out.append(pts[-1]); return out

def interp(tab,t):
    for (a,x),(b,y) in zip(tab,tab[1:]):
        if t<=b:
            u=(t-a)/(b-a); u=u*u*(3-2*u); return x+(y-x)*u
    return tab[-1][1]

def poly(pts,close=True):
    return 'M'+' L'.join(f'{x:.1f},{y:.1f}' for x,y in pts)+(' Z' if close else '')

# centreline: neck at the top, round the left, under, up the right, tail curling in under the chin
def polar(deg,r): a=math.radians(deg); return (256+r*math.cos(a), 256+r*math.sin(a))
line=catmull([polar(d,r) for d,r in [(-88,160),(-125,166),(-165,168),(-205,170),(-245,170),(-285,170),(-325,170),(-352,173),(-372,173),(-386,160),(-389,138),(-379,122)]],40)
L=[0]
for a,b in zip(line,line[1:]): L.append(L[-1]+math.dist(a,b))
T=[l/L[-1] for l in L]
W=[(0,56),(.1,64),(.3,86),(.52,70),(.72,42),(.9,19),(1,3)]
def frame(i):
    a=line[max(i-2,0)]; b=line[min(i+2,len(line)-1)]
    dx,dy=b[0]-a[0],b[1]-a[1]; d=math.hypot(dx,dy); tx,ty=dx/d,dy/d
    n=(-ty,tx)
    p=line[i]
    if (p[0]-256)*n[0]+(p[1]-256)*n[1]<0: n=(-n[0],-n[1])
    return p,(tx,ty),n   # n points outward
def off(i,k):
    p,_,n=frame(i); w=interp(W,T[i])/2
    return (p[0]+n[0]*w*k, p[1]+n[1]*w*k)

def at(t): return min(range(len(T)),key=lambda i:abs(T[i]-t))

def dragon(body=INK, edge=PAPER, detail=BELLY, inner=True):
    s=[]
    # dorsal spines, each sized by the body under it: one shape, many resolutions
    t=.07
    spines=[]
    while t<.9:
        w=interp(W,t); span=w*.46/L[-1]
        i,j=at(t),at(min(t+span,1))
        a=off(i,.86); b=off(j,.86)
        p,tg,n=frame(j)
        tip=(b[0]+n[0]*w*.36+tg[0]*w*.12, b[1]+n[1]*w*.36+tg[1]*w*.12)
        m=off(at(t+span*.45),1.3)
        spines.append(f'M{a[0]:.1f},{a[1]:.1f} Q{m[0]:.1f},{m[1]:.1f} {tip[0]:.1f},{tip[1]:.1f} L{b[0]:.1f},{b[1]:.1f} Z')
        t+=span*1.12
    s.append(f'<path d="{" ".join(spines)}" fill="{body}" stroke="{body}" stroke-width="3" stroke-linejoin="round"/>')
    # tail tip: a leaf-shaped fin
    p,tg,n=frame(len(line)-1)
    def q(u,v): return f'{p[0]+tg[0]*u+n[0]*v:.1f},{p[1]+tg[1]*u+n[1]*v:.1f}'
    s.append(f'<path d="M{q(-14,0)} Q{q(2,18)} {q(34,2)} Q{q(4,-17)} {q(-14,0)} Z" fill="{body}"/>')
    outer=[off(i,1) for i in range(len(line))]; inr=[off(i,-1) for i in range(len(line))]
    s.append(f'<path d="{poly(outer+inr[::-1])}" fill="{body}"/>')
    # belly plates along the inside
    plates=[]
    t=.09
    while t<.86:
        w=interp(W,t); i=at(t); a=off(i,-.84); c=off(i,-.48); m=off(at(t+w*.13/L[-1]),-.68)
        plates.append(f'<path d="M{a[0]:.1f},{a[1]:.1f} Q{m[0]:.1f},{m[1]:.1f} {c[0]:.1f},{c[1]:.1f}" stroke-width="{max(w*.065,1.4):.1f}"/>')
        t+=w*.23/L[-1]
    s.append(f'<g fill="none" stroke="{detail}" stroke-linecap="round">{"".join(plates)}</g>')
    # folded wing over the flank
    s.append(f'''<g stroke-linejoin="round">
<path d="M128,230 C150,262 170,300 214,372 C190,358 176,362 168,376 C160,352 144,346 128,352 C126,328 112,316 92,316 C102,290 108,258 128,230 Z" fill="{body}" stroke="{detail}" stroke-width="5"/>
<path d="M128,232 C128,270 129,310 128,351 M129,233 C142,280 154,325 168,374" fill="none" stroke="{detail}" stroke-width="3.5" stroke-linecap="round"/></g>''')
    s.append(head(body,detail))
    return '\n'.join(s)

def head(body,detail):
    # local frame: neck joins at (0,0), snout along +x
    return f'''<g transform="translate(250,98) rotate(14) scale(1.08)">
<path d="M18,-30 C-6,-62 -34,-74 -70,-70 C-44,-60 -30,-44 -20,-22 Z" fill="{body}"/>
<path d="M42,-32 C30,-60 8,-82 -26,-90 C-4,-70 6,-52 10,-30 Z" fill="{body}"/>
<path d="M-12,-30 C10,-44 46,-48 70,-30 C84,-18 100,-14 120,-10 C136,-6 140,8 132,18 C122,30 98,30 80,32 C62,48 30,50 8,36 L-12,30 Z" fill="{body}"/>
<path d="M2,12 L-30,30 L-2,28 L-16,48 L18,36 Z" fill="{body}"/>
<path d="M132,17 C110,22 88,18 68,24 C56,28 44,26 36,20" fill="none" stroke="{detail}" stroke-width="4" stroke-linecap="round"/>
<path d="M88,22 l5,9 l5,-10 Z" fill="{PAPER}"/>
<ellipse cx="46" cy="-9" rx="19" ry="15" transform="rotate(12 46 -9)" fill="{AMBER}"/>
<ellipse cx="51" cy="-8" rx="4.6" ry="13" transform="rotate(10 51 -8)" fill="{INK}"/>
<circle cx="43" cy="-15" r="4" fill="#fff"/>
<path d="M22,-28 C38,-36 58,-32 72,-18" fill="none" stroke="{detail}" stroke-width="6" stroke-linecap="round"/>
<path d="M113,0 q7,-5 12,1" fill="none" stroke="{detail}" stroke-width="4" stroke-linecap="round"/>
</g>'''

def pearl(body,detail,edge):
    # the hoard: a pearl that holds the whole mark again, at lower resolution
    mini=dragon(body,edge,detail)
    mini2=f'<circle cx="256" cy="256" r="62" fill="url(#glow)"/>'
    return f'''<circle cx="258" cy="268" r="62" fill="url(#glow)"/>
<g transform="translate(258,268) scale(.2) translate(-256,-256)">{mini}{mini2}</g>
<path d="M222,244 q10,-24 36,-28" fill="none" stroke="#fff" stroke-width="7" stroke-linecap="round" opacity=".85"/>'''

DEFS=f'<defs><radialGradient id="glow" cx=".38" cy=".34" r=".72"><stop offset="0" stop-color="#fff3c4"/><stop offset=".55" stop-color="{GLOW}"/><stop offset="1" stop-color="{AMBER}"/></radialGradient></defs>'
def svg(inner,w=512,h=512,bg=None):
    b=f'<rect width="{w}" height="{h}" rx="48" fill="{bg}"/>' if bg else ''
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">{DEFS}{b}{inner}</svg>\n'

def mark(dark):
    body,detail=(('#2a2540','#a797d6') if not dark else ('#6d5fa0','#cbbdf5'))
    return '<g transform="translate(256,272) scale(.9) translate(-256,-256)">'+pearl(body,detail,PAPER)+dragon(body,PAPER,detail)+'</g>'

def soup():
    ink='#2a2540'; lil='#a797d6'
    def cube(x,y,s,c,rot):
        return f'<rect x="{-s/2}" y="{-s/2}" width="{s}" height="{s}" rx="{s*.24}" fill="{c}" stroke="{ink}" stroke-width="7" transform="translate({x},{y}) rotate({rot})"/>'
    links='M150,296 L112,330 M150,296 L196,336 M368,300 L330,338 M368,300 L406,326 M196,336 Q262,368 330,338'
    return f'''
<ellipse cx="256" cy="304" rx="208" ry="66" fill="{ink}"/>
<ellipse cx="256" cy="308" rx="188" ry="52" fill="{TEAL}"/>
<path d="{links}" fill="none" stroke="#d8fff4" stroke-width="5" stroke-linecap="round"/>
{cube(150,296,38,AMBER,14)}{cube(112,332,22,GLOW,-12)}{cube(196,336,25,'#ef6f6c',22)}
{cube(368,298,34,'#ef6f6c',-18)}{cube(330,338,26,AMBER,10)}{cube(406,326,21,GLOW,30)}
<ellipse cx="262" cy="316" rx="96" ry="22" fill="none" stroke="#8fe0d2" stroke-width="5"/>
<g transform="translate(222,262) rotate(-4) scale(1.12)">{head(ink,lil).replace('translate(250,98) rotate(14) scale(1.08)','')}</g>
<path d="M190,262 C196,290 200,305 196,318 Q250,338 294,316 C282,302 266,296 262,280 Z" fill="{ink}"/>
<path d="M196,318 Q250,338 294,316" fill="none" stroke="#8fe0d2" stroke-width="6" stroke-linecap="round"/>
<path d="M48,304 C54,344 144,370 256,370 C368,370 458,344 464,304 C464,400 388,466 322,474 L190,474 C124,466 48,400 48,304 Z" fill="{ink}"/>
<path d="M196,474 h120 l10,22 h-140 Z" fill="{ink}"/>
<path d="M84,380 Q256,450 428,380" fill="none" stroke="{lil}" stroke-width="7" stroke-linecap="round"/>
<g fill="{lil}"><circle cx="150" cy="404" r="9"/><circle cx="256" cy="415" r="13" fill="{AMBER}"/><circle cx="362" cy="404" r="9"/></g>
<g fill="none" stroke="{lil}" stroke-width="13" stroke-linecap="round">
<path d="M122,236 C92,206 150,180 120,148 C102,128 108,110 122,98"/>
<path d="M404,238 C436,204 372,182 404,146 C420,128 416,112 406,102"/>
<path d="M148,112 C132,86 172,70 158,44" stroke-width="9"/></g>
<circle cx="408" cy="70" r="13" fill="{AMBER}"/><circle cx="120" cy="68" r="7" fill="{AMBER}"/>
'''

open('holokeep.svg','w').write(svg(mark(False)))
open('holokeep-dark.svg','w').write(svg(mark(True)))
open('datasoup.svg','w').write(svg(soup()))

def lockup(mk,word,col,vb=512,tw=1500):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {tw} 512" width="{tw}" height="512">{DEFS}{mk}'
            f'<text x="548" y="318" font-family="C059" font-weight="bold" font-size="196" letter-spacing="-3" fill="{col}">{word}</text></svg>\n')
amb=lambda a,b,c:f'{a}<tspan fill="{AMBER}">{b}</tspan>{c}'
for suf,col,dk in (('','#2a2540',False),('-dark','#e9e4fa',True)):
    open(f'holokeep-lockup{suf}.svg','w').write(lockup(mark(dk),f'hol<tspan fill="{AMBER}">o</tspan>keep',col,tw=1460))
open('datasoup-lockup.svg','w').write(lockup(soup(),f'data s<tspan fill="{AMBER}">o</tspan>up','#2a2540',tw=1620))
# the wordmarks as paths, so they look the same without the font
for name in ('holokeep-lockup','holokeep-lockup-dark','datasoup-lockup'):
    subprocess.run(['inkscape',f'{name}.svg','--export-text-to-path','--export-plain-svg','-o',f'{name}.svg'],check=True,capture_output=True)
