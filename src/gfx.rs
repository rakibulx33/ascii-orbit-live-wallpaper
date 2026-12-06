//! GL 3.3 core, two passes. Pass 1 evaluates the scene once per character
//! cell into an RGBA16F field (rgb + glyph id) and merges the battle overlay.
//! Pass 2 draws glyphs 1:1 from the embedded font atlas and adds bloom.

use glow::HasContext;
use std::collections::HashMap;

pub const VERT: &str = r#"#version 330 core
void main(){
  vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}"#;

pub const SCENE: &str = r#"#version 330 core
out vec4 outC;
uniform sampler2D uOver;
uniform vec2 uCell; uniform ivec2 uGrid;
uniform float uT, uStrength;
uniform float uSpin, uRingT;     // planet rotation angle; ring particle clock
uniform vec2 uPtr; uniform float uPtrAmt;
uniform vec3 uTrail[24];
uniform vec3 uPulse; uniform vec3 uPulseCol;
// camera
uniform vec3 uEye, uCR, uCU, uCF; uniform float uFoc; uniform vec2 uCtr;
// bodies (world units)
uniform vec3 uStarP, uPlanetP, uAxis, uGateP, uGateN;
uniform vec4 uMoon[4];      // xyz, active
uniform vec4 uMoonD[4];     // disk fill, io 0..1, crack, -
uniform vec4 uComet[2];     // screen head xy, tail xy
uniform float uCometA[2];
// planet, projected (px) + camera-space frame for the existing ring / surface shading
uniform vec2 uC; uniform float uR;
uniform float uRingReveal, uRingScale, uPlanetReveal, uDissolve, uFade, uSeedAmt, uTxtAmt, uFlare, uCorrupt, uAtmo;
uniform vec3 uL, uN, uE1, uE2;
// live data
uniform float uHeat[8];
uniform float uScorch[8];
uniform vec3 uBite[3];   // memory-ring bites: angle, half width, depth
uniform vec3 uRing;      // mem used, cache, swap used (-1 = no swap)
uniform float uCpu, uLoad, uProcs, uZomb, uOrbits, uNebula, uStarSpin;
uniform vec2 uNet;       // rx, tx 0..1
// ships and defenders as 3D hulls: 3 texels each (pos+radius, heading+length, rgb+flags)
uniform sampler2D uObj; uniform int uObjN;
uniform vec3 uPal[16];
uniform vec3 uPlanetHi, uPlanetMid, uPlanetLo, uRingCol;
uniform int uRamp[32]; uniform int uRampN;
uniform int uWord[12]; uniform int uWordN;
uniform int uTxt[200]; uniform ivec2 uTxtOrg;
uniform int uSeed[7]; uniform ivec2 uSeedOrg;

const float PI = 3.14159265, TAU = 6.2831853;
const float STAR_R = 2.4, PLANET_R = 1.0, MOON_R = 0.45, GATE_R = 2.0;
const float ORBIT_P = 9.0, ORBIT_G = 13.0, BELT0 = 16.0, BELT1 = 18.5;

uint pcg(uint v){ uint s=v*747796405u+2891336453u; uint w=((s>>((s>>28u)+4u))^s)*277803737u; return (w>>22u)^w; }
float hsh(ivec2 p, int s){ return float(pcg(uint(p.x)*73856093u ^ pcg(uint(p.y)*19349663u + uint(s)*83492791u))) / 4294967295.0; }
float h3(ivec3 p){ return hsh(p.xy, p.z*7 + 1); }
float sat(float x){ return clamp(x,0.,1.); }
float vnoise(vec3 p){
  ivec3 i = ivec3(floor(p)); vec3 f = fract(p); f = f*f*(3.-2.*f);
  float a=h3(i), b=h3(i+ivec3(1,0,0)), c=h3(i+ivec3(0,1,0)), d=h3(i+ivec3(1,1,0));
  float e=h3(i+ivec3(0,0,1)), g=h3(i+ivec3(1,0,1)), h=h3(i+ivec3(0,1,1)), k=h3(i+ivec3(1,1,1));
  return mix(mix(mix(a,b,f.x),mix(c,d,f.x),f.y), mix(mix(e,g,f.x),mix(h,k,f.x),f.y), f.z);
}
float fbm(vec3 p){ return 0.55*vnoise(p) + 0.30*vnoise(p*2.03+7.1) + 0.15*vnoise(p*4.11+3.3); }
vec3 toCam(vec3 v){ return vec3(dot(v,uCR), dot(v,uCU), -dot(v,uCF)); }
int ramp(float k){ return uRamp[clamp(int(sat(k)*float(uRampN-1)), 0, uRampN-1)]; }
// ray-sphere: nearest positive t, or 1e9
float sphere(vec3 ro, vec3 rd, vec3 c, float r){
  vec3 oc = ro-c; float b = dot(oc,rd); float h = b*b - (dot(oc,oc)-r*r);
  if(h < 0.) return 1e9;
  float t = -b - sqrt(h);
  return t > 0. ? t : 1e9;
}
float plane(vec3 ro, vec3 rd, vec3 p, vec3 n){
  float dn = dot(rd,n);
  if(abs(dn) < 1e-5) return 1e9;
  float t = dot(p-ro, n)/dn;
  return t > 0. ? t : 1e9;
}
float ringDensity(float u){
  if(u<=0. || u>=1.) return 0.;
  float d = mix(0.30, 1.0, smoothstep(0.10,0.18,u));
  d = mix(d, 0.04, smoothstep(0.55,0.58,u));          // Cassini division
  d = mix(d, 0.82, smoothstep(0.63,0.67,u));
  d *= 1.0 - smoothstep(0.95,1.0,u);
  d *= smoothstep(0.0,0.03,u);
  d *= 0.70 + 0.30*sin(u*170. + sin(u*43.)*2.);
  return d;
}
// CPU core sectors around the star, by screen angle (y down): sector k is centred at
// (k+0.5)/8 turn - pi, the same mapping the sim uses for hover and hog fire
float sector(float a, int which){
  float sf = mod(a + PI, TAU)/TAU*8. - 0.5;
  float s0 = floor(sf); int i0 = (int(s0)+8)%8; int i1 = (i0+1)%8;
  float f = sf-s0;
  return which==0 ? mix(uHeat[i0], uHeat[i1], f) : mix(uScorch[i0], uScorch[i1], f);
}

void main(){
  ivec2 gc = ivec2(gl_FragCoord.xy);
  ivec2 cell = ivec2(gc.x, uGrid.y-1-gc.y);
  vec2 P = (vec2(cell)+0.5)*uCell;
  float t = uT;
  vec3 rgb = vec3(0.); int glyph = 0;
  float best = 1e8;
  vec3 ro = uEye;
  vec3 rd = normalize(uCF*uFoc + uCR*(P.x-uCtr.x) + uCU*(uCtr.y-P.y));
  float cellA = uCell.y/uFoc;       // angular size of one cell

  // ---- pointer energy -------------------------------------------------
  float dm = length(P-uPtr);
  float lens = exp(-dm*dm/(2.*95.*95.))*uPtrAmt;
  float wake = 0.;
  for(int k=0;k<24;k++){
    if(uTrail[k].z>0.){
      float age=t-uTrail[k].z; float dd=length(P-uTrail[k].xy);
      wake += exp(-age*1.7)*exp(-dd*dd/(2.*62.*62.));
    }
  }
  wake *= uPtrAmt;
  float pa=t-uPulse.z, pulse=0.;
  if(uPulse.z>0. && pa>0. && pa<2.6){ float rr=pa*820.; float x=(length(P-uPulse.xy)-rr)/55.; pulse=exp(-x*x)*exp(-pa*1.4); }
  float excite = clamp((lens + wake*0.9 + pulse*1.2)*uStrength, 0., 1.6);

  // ---- the star: CPU --------------------------------------------------
  float tStar = sphere(ro, rd, uStarP, STAR_R);
  if(tStar < best){
    best = tStar;
    vec3 n = normalize(ro + rd*tStar - uStarP);
    float mu = sat(-dot(n, rd));
    float lon = atan(n.z, n.x), lat = asin(clamp(n.y,-1.,1.));
    float gran = hsh(ivec2(int(floor((lon - uStarSpin)*14.)), int(floor(lat*9.)) + int(t*1.3)*97), 41);
    float sa = atan(-dot(n,uCU), dot(n,uCR));
    float heat = sector(sa, 0), scor = sector(sa, 1);
    float br = (0.55 + 0.55*sqrt(mu))*(0.70 + 0.45*uCpu) + (gran-0.5)*0.30 + 0.45*heat*heat;
    br *= 1.0 - 0.55*scor;                          // hogs leave sunspots on their core
    vec3 hot = mix(vec3(1.0,0.93,0.72), vec3(1.0,0.52,0.22), sat(uLoad));
    vec3 c = mix(hot*vec3(0.9,0.55,0.3), hot, sat(br));
    c = mix(c, vec3(1.0,0.35,0.15), heat*0.5);
    glyph = ramp(0.35 + br*0.6 + (gran-0.5)*0.2);
    if(scor > 0.05 && hsh(cell, int(t*3.)+51) < scor*0.6) glyph = 35-32;
    rgb = c*br*(1.0+0.6*excite)*uFade;
  } else {
    // corona and prominences: where the ray passes close to the limb
    vec3 oc = ro - uStarP; float tc = -dot(oc, rd);
    if(tc > 0. && tc < best){
      vec3 cp = oc + rd*tc; float d = length(cp);
      float alt = (d - STAR_R)/STAR_R;
      if(alt > 0. && alt < 1.2){
        float a = atan(-dot(cp,uCU), dot(cp,uCR));
        float heat = sector(a, 0);
        float h = 0.10 + 0.55*heat*(0.65 + 0.35*sin(a*11. + t*1.7));
        float k = hsh(ivec2(int(a*60.), int(alt*30.) + int(t*4.)), 61);
        float corona = exp(-alt*7.)*(0.55 + 0.45*uCpu);
        if(alt < h && k < 0.55*(1.0 - alt/h)){
          glyph = (k < 0.15 ? 126 : (k < 0.3 ? 41 : 42)) - 32;
          rgb = mix(vec3(1.0,0.75,0.35), vec3(1.0,0.30,0.12), heat)*(0.5+0.6*(1.0-alt/h))*uFade;
          best = tc;
        } else if(k < corona*0.45){
          glyph = 46-32; rgb = vec3(1.0,0.82,0.55)*corona*0.5*uFade; best = tc;
        }
      }
    }
  }

  // ---- the planet and its rings: memory -------------------------------
  float kpx = uR / PLANET_R;              // px per world unit at the planet
  vec2 q = vec2(P.x-uC.x, uC.y-P.y);
  float R = uR;
  vec3 N = normalize(uN), L = normalize(uL);
  float tS = sphere(ro, rd, uPlanetP, PLANET_R);
  float tRg = plane(ro, rd, uPlanetP, uAxis);
  bool inDisk = tS < 1e8;
  vec3 hc = toCam(ro + rd*min(tS, 1e3) - uPlanetP)*kpx;
  float zs = inDisk ? hc.z : 0.;
  vec3 Pw = tRg < 1e8 ? toCam(ro + rd*tRg - uPlanetP)*kpx : vec3(1e6);
  float dsph = length(q);
  float rr = length(Pw)/uRingScale;
  float u = (rr - 1.32*R)/(1.10*R);
  u += (0.030*sin(dm*0.07 - t*9.)*exp(-dm/210.)*uPtrAmt + 0.02*pulse*sin(dm*0.2))*uStrength;
  float revealR = uRingReveal*2.7*R*uRingScale;
  float ringVis = 1.0 - smoothstep(revealR-60., revealR+20., length(Pw));
  float used = uRing.x, cache = uRing.y;
  float band = u < used ? 1.0 : (u < used+cache ? 0.62 : 0.16);
  float dens = ringDensity(u)*ringVis*band;
  if(u < used){   // leeches bite segments out of the used-memory band
    float ra = atan(dot(Pw,uE2), dot(Pw,uE1));
    for(int i=0;i<3;i++){
      vec3 bt = uBite[i];
      if(bt.z > 0.){ float dd = abs(mod(ra-bt.x+PI, TAU)-PI); dens *= 1.0 - bt.z*(1.0-smoothstep(bt.y*0.5, bt.y, dd))*(0.85+0.15*sin(t*2.+float(i))); }
    }
  }
  float swapD = 0.;
  if(uRing.z >= 0. && u > 1.07 && u < 1.15) swapD = (0.30 + 0.55*uRing.z) * smoothstep(1.07,1.09,u) * (1.0-smoothstep(1.13,1.15,u)) * ringVis;
  dens = max(dens, swapD);
  bool ringHit = dens > 0.02 && tRg < best && tRg < tS;
  bool planetHit = inDisk && !ringHit && tS < best;

  if(ringHit){
    best = tRg;
    float theta = atan(dot(Pw,uE2), dot(Pw,uE1));
    float om = 1.1/pow(max(rr/R,0.5),1.5);
    ivec2 lat = ivec2(int(floor(rr/(R*0.045))), int(floor((theta + uRingT*om)*18.)));
    float j = hsh(lat, 1);
    float b = dot(Pw, L);
    float disc = b*b - (dot(Pw,Pw) - R*R);
    float shadow = (b<0.) ? smoothstep(0., 0.12*R*R, disc) : 0.;
    float lit = 0.50 + 0.50*smoothstep(-0.1, 0.5, abs(dot(N,L)));
    float front = 0.48 + 1.02*smoothstep(-0.8*R, 1.1*R, Pw.z);
    float br = dens*lit*(1.0-0.52*shadow)*front;
    br *= 1.0 + 1.5*excite + 1.2*uFlare;
    br *= 1.0 - 0.80*uDissolve;
    br = clamp(br, 0., 1.6);
    float k = sat(br*0.62 + (j-0.5)*0.40)*0.74*float(uRampN-1);
    glyph = (br < 0.07) ? 0 : uRamp[int(k)];
    if(hsh(cell, int(t*7.)) < uDissolve*1.15) glyph = 65 + int(hsh(cell, int(t*3.)+9)*26.);
    vec3 c0=uRingCol*vec3(0.16,0.30,0.62), c2=mix(uRingCol, vec3(1.0), 0.8);
    rgb = mix(c0, uRingCol, sat(br*1.15)) + c2*pow(sat(br),3.0)*0.45;
    if(u >= used && u < used+cache) rgb = mix(rgb, vec3(0.75,0.95,1.0)*br, 0.45);       // cache shimmers
    if(swapD > 0.02) rgb = mix(vec3(0.95,0.55,0.25), vec3(1.0,0.2,0.15), uRing.z)*br;   // swap
    rgb = mix(rgb, mix(uRingCol,vec3(1.),0.7)*br*1.2, sat(excite + uFlare*0.6)*0.55);
    rgb *= uFade;
  } else if(planetHit){
    best = tS;
    vec3 n = normalize(hc);
    float diff = dot(n, L);
    float lit = pow(sat((diff+0.18)/1.18), 0.9);
    float s = dot(n, N);
    float tt = s*0.5+0.5;
    float bnd = 0.5+0.5*sin(tt*23. + 1.6*sin(tt*9.) + 0.35*sin(t*0.25+tt*5.));
    vec3 mag = mix(uPlanetLo, vec3(0.86,0.26,0.62), 0.6);
    vec3 c = mix(uPlanetHi, uPlanetMid, smoothstep(0.0,0.4,tt));
    c = mix(c, mix(uPlanetLo,mag,bnd), smoothstep(0.35,0.62,tt)*(0.55+0.45*bnd));
    c = mix(c, mix(uPlanetMid, uPlanetHi, 0.3), smoothstep(0.70,1.0,tt));
    float lon = atan(dot(n,uE2), dot(n,uE1)) - uSpin;
    float land = sin(lon*3. + 1.7*sin(s*4.)) * sin(s*5. + lon*2.);   // drifting continents and storms
    c *= 0.84 + 0.24*land;
    // night side: city lights = cached pages still warm
    float night = sat(-diff*1.6);
    float ringSh = 0.;
    float dn = dot(L,N);
    if(abs(dn)>0.02){
      float tq = -dot(n*R,N)/dn;
      if(tq>0.){ vec3 I = n*R + tq*L; float uu=(length(I)/uRingScale-1.32*R)/(1.10*R); ringSh = ringDensity(uu)*0.75; }
    }
    float limbW = 0.30;
    float br = (0.20 + 0.95*lit)*(1.0-ringSh)*(0.62+0.38*sqrt(max(n.z,0.)));
    br *= 1.0 + 0.9*excite;
    int wi = int(floor(lon/TAU*float(uWordN)*20.)) + int(floor(s*9.))*3;
    wi = (wi % uWordN + uWordN) % uWordN;
    glyph = uWord[wi];
    if(excite>0.5 && glyph>=65) glyph -= 32;
    if(n.z < limbW){
      float a = atan(q.y,q.x);
      float cx=abs(cos(a)), sy=abs(sin(a));
      if(sy>0.82) glyph = 45-32;
      else if(cx>0.82) glyph = 124-32;
      else glyph = ((cos(a)*sin(a))>0.) ? (92-32) : (47-32);
      if(n.z > limbW-0.07 && hsh(cell,5)>0.55) glyph = (hsh(cell,6)>0.5 ? 37 : 120)-32;
      br *= 1.15;
    }
    float scan = 0.;
    float revealY = mix(uC.y-R-50., uC.y+R+50., uPlanetReveal);
    float rv = 1.0 - smoothstep(revealY-30., revealY, P.y);
    if(uPlanetReveal < 0.999){ scan = exp(-pow((P.y-revealY)/14.,2.)); if(rv<0.01 && scan<0.05) glyph = 0; }
    float corr = max(uDissolve*1.1, uCorrupt*0.35*(0.6+0.4*sin(t*0.7+float(cell.x)*0.05)));
    if(hsh(cell, int(t*2.)+3) < corr) glyph = 65 + int(hsh(cell,int(t*1.)+4)*26.);
    vec3 col = c*br;
    if(night > 0.2 && hsh(ivec2(int(lon*40.), int(s*30.)), 77) < 0.10*cache*4.){
      col = vec3(1.0,0.78,0.42)*0.35*night; glyph = 46-32;
    }
    col = mix(col, uPal[3]*br*0.7, uCorrupt*0.45);
    col = mix(col, vec3(0.8,0.2,0.12)*br*0.6, uDissolve*0.7);
    col *= 1.0 - 0.82*uDissolve;
    col = mix(col, vec3(1.0)*1.4, scan*0.9);
    col *= (rv>0.01 || scan>0.05) ? 1.0 : 0.0;
    rgb = col*uFade;
  }

  // ---- disk moons -----------------------------------------------------
  for(int i=0;i<4;i++){
    if(uMoon[i].w < 0.5) continue;
    vec3 mc = uMoon[i].xyz;
    // never smaller than ~1.5 cells on screen, so a far moon still reads as a moon
    float mr = max(MOON_R, length(mc-ro)*cellA*0.75);
    float tm = sphere(ro, rd, mc, mr);
    vec4 md = uMoonD[i];
    if(tm < best){
      best = tm;
      vec3 hp = ro + rd*tm;
      vec3 n = normalize(hp - mc);
      vec3 Lm = normalize(uStarP - mc);
      float lit = sat(dot(n, Lm))*0.95 + 0.07;
      float mu = sat(-dot(n, rd));
      float lon = atan(n.z, n.x), la = asin(clamp(n.y,-1.,1.));
      float cr = vnoise(n*4.0 + float(i)*7.) * 0.6 + vnoise(n*9.0 + float(i)*3.)*0.4;
      float br = lit*(0.45 + 0.55*mu)*(1.0 - 0.22*md.x)*(0.55 + 0.75*smoothstep(0.30, 0.65, cr));
      const int MR[9] = int[9](14, 26, 13, 29, 11, 10, 3, 5, 32);   // . : - = + * # % @
      glyph = br < 0.04 ? 0 : MR[clamp(int(pow(sat(br*1.25), 0.8)*8.), 0, 8)];
      vec3 tintM = i==0 ? vec3(0.70,0.88,1.0) : (i==1 ? vec3(1.0,0.86,0.62) : (i==2 ? vec3(1.0,0.70,0.78) : vec3(0.65,1.0,0.80)));
      vec3 c = mix(tintM, tintM*vec3(0.75,0.68,0.80), md.x);
      if(md.z > 0.08 && hsh(cell, int(t*3.)+i) < md.z*0.5){ glyph = (hsh(cell,i+7) > 0.5 ? 35 : 120)-32; c = vec3(1.0,0.45,0.25); }
      rgb = c*(0.22 + 1.45*br)*(1.0+0.6*excite)*uFade;
    } else {
      // I/O dust plume around a busy disk
      vec3 oc = ro - mc; float tc = -dot(oc, rd);
      if(md.y > 0.02 && tc > 0. && tc < best){
        float d = length(oc + rd*tc)/mr;
        if(d > 1.0 && d < 2.6){
          float k = hsh(ivec2(int(atan(dot(oc+rd*tc, uCU), dot(oc+rd*tc, uCR))*12. + t*2.), int(d*5.)), 95+i);
          if(k < md.y*0.5*(2.6-d)){ glyph = 46-32; rgb = vec3(0.75,0.65,0.5)*0.45*uFade; best = tc; }
        }
      }
    }
  }

  // ---- ships and defenders: lit 3D hulls, depth-sorted with the worlds -
  for(int i=0;i<64;i++){
    if(i >= uObjN) break;
    vec4 A = texelFetch(uObj, ivec2(i,0), 0);
    vec4 B = texelFetch(uObj, ivec2(i,1), 0);
    vec3 oc = ro - A.xyz;
    float rb = A.w*max(B.w, 2.3);
    float bq = dot(oc, rd);
    if(bq*bq - dot(oc,oc) + rb*rb < 0.) continue;          // bounding sphere miss
    vec3 u = B.xyz;
    vec3 v = normalize(cross(u, abs(u.y) < 0.9 ? vec3(0.,1.,0.) : vec3(1.,0.,0.)));
    vec3 w = cross(u, v);
    // hull = fuselage (long along the heading) + wings (wide, flat, set back), nearest wins
    float ax = A.w*B.w, bx = A.w;
    float th = 1e9; vec3 lp = vec3(0.); vec3 n = vec3(0.,0.,1.); bool wing = false;
    for(int part=0; part<2; part++){
      vec3 sz = part==0 ? vec3(ax, bx, bx) : vec3(ax*0.42, bx*2.3, bx*0.22);
      vec3 cc = part==0 ? oc : oc + u*ax*0.25;
      vec3 o2 = vec3(dot(cc,u)/sz.x, dot(cc,w)/sz.y, dot(cc,v)/sz.z);
      vec3 d2 = vec3(dot(rd,u)/sz.x, dot(rd,w)/sz.y, dot(rd,v)/sz.z);
      float qa = dot(d2,d2), qb = dot(o2,d2), qc = dot(o2,o2) - 1.;
      float qh = qb*qb - qa*qc;
      if(qh < 0.) continue;
      float tp = (-qb - sqrt(qh))/qa;
      if(tp > 0. && tp < th){
        th = tp; lp = o2 + d2*tp; wing = part==1;
        n = normalize(u*lp.x/sz.x + w*lp.y/sz.y + v*lp.z/sz.z);
        if(wing) lp.x = lp.x*0.42 - 0.25;                    // back to fuselage units
      }
    }
    if(th <= 0. || th >= best) continue;
    best = th;
    vec4 C = texelFetch(uObj, ivec2(i,2), 0);
    int fl = int(C.w + 0.5);
    vec3 hp = ro + rd*th;
    float lit = sat(dot(n, normalize(uStarP - hp)));
    float rim = pow(1. - sat(-dot(n, rd)), 2.);
    float br = 0.20 + 0.85*lit + 0.45*rim;
    if((fl & 1) != 0) br *= 1.35;                           // hovered
    vec3 col = C.rgb*br;
    const int HR[8] = int[8](14, 26, 29, 11, 10, 3, 5, 32);  // . : = + * # % @
    glyph = HR[clamp(int(sat(br*0.8)*7.), 0, 7)];
    // the plating: a dark seam along the hull
    if(!wing && abs(lp.y) < 0.12 && lp.x > -0.5) { glyph = 61-32; col *= 0.7; }
    if(wing) { glyph = (abs(lp.y) > 0.6 ? 45 : 61) - 32; col *= 0.85; }
    // engines at the back burn while the ship accelerates
    if((fl & 2) != 0 && !wing && lp.x < -0.62){
      float f = 0.65 + 0.35*sin(t*31. + float(i)*1.7);
      col = mix(col, vec3(1.0,0.70,0.35)*1.6*f, smoothstep(-0.62, -0.92, lp.x));
      glyph = 42-32;
    }
    if((fl & 4) != 0) col *= 0.45;                          // derelict / scout: dim
    rgb = col*uFade;
  }

  // ---- the wormhole gate: network -------------------------------------
  float tg = plane(ro, rd, uGateP, uGateN);
  if(tg < best){
    vec3 hp = ro + rd*tg - uGateP;
    float rg = length(hp);
    vec3 gx = normalize(cross(uGateN, vec3(0.,1.,0.))), gy = cross(gx, uGateN);
    float ang = atan(dot(hp,gy), dot(hp,gx));
    float net = sat(uNet.x + uNet.y);
    if(abs(rg - GATE_R) < 0.30){
      best = tg;
      float seg = fract(ang/TAU*24. + t*0.05);
      glyph = (seg < 0.5 ? 35 : 61) - 32;
      float pulseG = 0.55 + 0.45*sin(ang*3. - t*(1.0+3.0*net));
      rgb = mix(vec3(0.55,0.45,1.0), vec3(0.40,1.0,1.0), pulseG)*(0.85+0.6*net)*uFade;
      // intruders hitting the network make the ring flicker hot
      if(uAtmo > 0.02 && hsh(cell, int(t*8.)) < uAtmo*0.6) rgb = mix(rgb, vec3(1.0,0.45,0.85)*1.3, uAtmo);
    } else if(rg < GATE_R - 0.30){
      // event horizon: traffic swirls in (rx) and out (tx)
      float dir = uNet.x >= uNet.y ? 1.0 : -1.0;
      float s = ang + 2.4/(rg+0.25) + dir*t*(0.5+2.5*net);
      float k = hsh(ivec2(int(floor(s*7.)), int(floor(rg*6.))), 71);
      float fill = 0.22 + 0.55*net;
      if(k < fill){
        best = tg;
        glyph = (k < fill*0.3 ? 42 : (k < fill*0.6 ? 58 : 46)) - 32;
        rgb = mix(vec3(0.60,0.35,1.0), vec3(0.45,1.0,0.95), sat(1.0-rg/GATE_R))*(0.55+0.6*net)*uFade;
      }
    }
  }

  // ---- ecliptic: asteroid belt (processes) and orbit lines ------------
  float te = plane(ro, rd, vec3(0.), vec3(0.,1.,0.));
  if(te < best){
    vec3 e = ro + rd*te;
    float re = length(e.xz);
    float tol = min(te*cellA*0.7/max(abs(rd.y), 0.04), 2.5);
    float ea = atan(e.z, e.x);
    if(re > BELT0 && re < BELT1){
      // one rock per bin, drawn only by the cell its centre projects into
      float rot = t*0.004;
      vec2 bf = floor(vec2((ea + rot)*re, re)*1.6);
      ivec2 b = ivec2(bf);
      float k = hsh(b, 83);
      float fill = 0.16 + 0.50*uProcs;
      vec2 rc = (bf + 0.2 + 0.6*vec2(hsh(b, 85), hsh(b, 86)))/1.6;
      float ra = rc.x/max(rc.y, 1.) - rot;
      vec3 rw = vec3(cos(ra)*rc.y, (hsh(b, 87)-0.5)*0.6, sin(ra)*rc.y) - ro;
      float rz = dot(rw, uCF);
      vec2 rs = uCtr + vec2(dot(rw,uCR), -dot(rw,uCU))*uFoc/max(rz, 0.01);
      if(k < fill && rz > 0. && abs(rs.x-P.x) < uCell.x*0.5 && abs(rs.y-P.y) < uCell.y*0.5){
        best = te;
        bool zomb = hsh(b, 84) < uZomb;
        glyph = (k < fill*0.25 ? 111 : (k < fill*0.6 ? 46 : 39)) - 32;
        rgb = (zomb ? vec3(0.95,0.30,0.22) : vec3(0.78,0.72,0.62))*0.65*uFade;
      }
    }
    if(uOrbits > 0.01){
      for(int i=0;i<2;i++){
        float ro2 = i==0 ? ORBIT_P : ORBIT_G;
        if(abs(re - ro2) < tol && fract(ea*ro2*0.35) < 0.28){
          best = te; glyph = 46-32;
          rgb = vec3(0.40,0.58,0.85)*0.50*uOrbits*uFade;
        }
      }
    }
  }

  // ---- deep sky ------------------------------------------------------
  if(best > 1e7){
    float lon = atan(rd.z, rd.x), lat = asin(clamp(rd.y,-1.,1.));
    float cl = max(cos(lat), 0.05);
    vec3 gN = normalize(vec3(0.30, 0.85, 0.42));
    float milky = exp(-pow(dot(rd,gN)/0.17, 2.));
    // stars fixed on the sky sphere: they turn with the camera, with true parallax
    // one star per sky bin, at a jittered point: only the cell holding that point draws it,
    // so a star is always exactly one glyph however the camera turns
    vec2 cA = uCell/uFoc;
    vec2 sp = vec2(lon*cl, lat);
    for(int k=0;k<3;k++){
      vec2 B = cA*(2.5 + float(k)*1.6);
      vec2 bf = floor(sp/B);
      ivec2 b = ivec2(bf);
      float h = hsh(b, 11+k);
      vec2 ctr = (bf + 0.15 + 0.7*vec2(hsh(b, 23+k), hsh(b, 37+k)))*B;
      float lc = ctr.x/cl, ac = ctr.y;
      vec3 sd = vec3(cos(ac)*cos(lc), sin(ac), cos(ac)*sin(lc));
      float sz = dot(sd, uCF);
      vec2 ss = uCtr + vec2(dot(sd,uCR), -dot(sd,uCU))*uFoc/max(sz, 1e-3);
      vec2 dd = abs(ss - P);
      if(h < 0.10 + 0.25*milky && sz > 0. && dd.x < uCell.x*0.5 && dd.y < uCell.y*0.5){
        float r = hsh(b, 53+k);
        float tw = 0.5+0.5*sin(t*(0.6+r*4.) + r*90.);
        glyph = (r > 0.96 ? 43 : (r > 0.85 ? 42 : (r > 0.6 ? 58 : 46))) - 32;
        vec3 sc = mix(vec3(0.55,0.65,1.0), vec3(1.0,0.85,0.65), hsh(b, 19));
        rgb = sc*(0.12 + 0.26*tw)*(1.0 - 0.25*float(k))*(r > 0.85 ? 1.5 : 1.0)*uFade;
        break;
      }
    }
    if(glyph == 0 && hsh(cell, 5) < 0.22){
      // nebula and the galactic band: faint glyph haze (noise only for the cells that may draw)
      float nb = fbm(rd*1.7 + vec3(0., 0., t*0.002));
      float neb = smoothstep(0.55, 0.85, nb)*uNebula;
      float band = milky*smoothstep(0.35, 0.8, fbm(rd*5.0))*0.7;
      float v = max(neb, band);
      if(v > 0.05 && hsh(cell, 5) < v*0.22){  // same hash as the gate above
        glyph = (v > 0.6 && hsh(cell, 6) < 0.3 ? 58 : 46) - 32;
        vec3 nc = mix(vec3(0.45,0.22,0.70), vec3(0.18,0.55,0.70), fbm(rd*3.1+11.));
        nc = mix(nc, vec3(0.70,0.72,0.85), band/(band+neb+1e-3));
        rgb = nc*v*0.45*uFade;
      }
    }
  }

  // ---- comets: fast new processes streaking past ----------------------
  for(int i=0;i<2;i++){
    if(uCometA[i] < 0.01 || best < 1e7) continue;
    vec2 hd = uComet[i].xy, tl = uComet[i].zw;
    vec2 ab = tl - hd; float l2 = max(dot(ab,ab), 1.);
    float f = sat(dot(P-hd, ab)/l2);
    float d = length(P - (hd + ab*f));
    if(d < uCell.y*0.6){
      if(f < 0.03){ glyph = 42-32; rgb = vec3(0.85,0.95,1.0)*0.9*uCometA[i]; }
      else if(hsh(cell, int(t*6.)) < 0.85 - f){ glyph = (f < 0.4 ? 45 : 46) - 32; rgb = vec3(0.55,0.80,1.0)*(1.0-f)*0.55*uCometA[i]; }
    }
  }

  // ---- pointer dust over empty space ----------------------------------
  if(glyph == 0 || best > 1e7){
    float ripple = 0.5+0.5*sin(dm*0.085 - t*1.8);
    float v = (lens*(0.25+0.55*ripple) + wake*0.75 + pulse*1.0)*uStrength;
    if(hsh(cell, int(t*3.)+21) < pow(sat(v), 1.25)*1.15){
      float k = sat(v*0.8 + (hsh(cell,int(t*3.)+22)-0.5)*0.3)*0.40*float(uRampN-1);
      glyph = uRamp[int(k)];
      vec3 dust = mix(uRingCol*vec3(0.25,0.45,0.85), mix(uRingCol,vec3(1.),0.75), sat(v));
      dust = mix(dust, uPulseCol, sat(pulse*1.5));
      rgb = dust*sat(v*1.4+0.15)*0.9;
    }
  }
  // ---- battle overlay -------------------------------------------------
  vec4 ov = texelFetch(uOver, cell, 0);
  int og = int(ov.r*255.+0.5);
  int fl = int(ov.a*255.+0.5);
  if((fl & 1) != 0){ glyph = 0; rgb = vec3(0.); }          // HUD / tooltip background
  if((fl & 2) != 0){ rgb *= 0.18; }                         // smoked glass behind the map
  if((fl & 4) != 0){ rgb *= 0.5; }                          // light glass behind status text
  if(og > 0 && uFade > 0.05){ glyph = og; rgb = uPal[int(ov.g*255.+0.5)]*ov.b*1.25*mix(1.0, 0.5, uDissolve); }
  ivec2 sc = cell - uSeedOrg;
  if(sc.y==0 && sc.x>=0 && sc.x<7 && uSeedAmt>0.01){ glyph=uSeed[sc.x]; rgb=vec3(0.62,0.86,1.0)*uSeedAmt*(0.75+0.25*sin(t*6.)); }
  ivec2 tc = cell - uTxtOrg;
  if(tc.x>=0 && tc.x<40 && tc.y>=0 && tc.y<5){
    int g = uTxt[tc.y*40+tc.x];
    rgb *= mix(1.0, 0.5, sat(uTxtAmt/0.9));                  // light glass behind the war report
    if(g>0){
      vec3 cc = tc.y==0 ? vec3(0.45,0.80,1.0) : tc.y==3 ? uPal[1]*0.9 : tc.y==4 ? uPal[3]*0.8 : vec3(0.30,0.42,0.60);
      glyph=g; rgb = cc*uTxtAmt*(1.0+0.6*excite);
    }
  }
  outC = vec4(rgb, float(glyph));
}"#;

/// Bloom once per cell (two mip levels of the cell field), so the per-pixel pass
/// needs one bilinear fetch instead of two trilinear mip fetches.
pub const BLOOM: &str = r#"#version 330 core
out vec4 o;
uniform sampler2D uCells; uniform vec2 uGridF; uniform float uBloom2;
void main(){
  vec2 uv = gl_FragCoord.xy/uGridF;
  vec3 b = 0.6*textureLod(uCells, uv, 1.5).rgb;
  if(uBloom2 > 0.) b += 0.4*textureLod(uCells, uv, 3.2).rgb;
  o = vec4(b, 1.);
}"#;

pub const COMPOSE: &str = r#"#version 330 core
out vec4 o;
uniform sampler2D uCells; uniform sampler2D uAtlas; uniform sampler2D uBloomT;
uniform vec2 uRes; uniform ivec2 uCellPx; uniform ivec2 uGrid; uniform float uGain, uBloom;
float hh(vec2 p){ return fract(sin(dot(p, vec2(12.9898,78.233)))*43758.5453); }
void main(){
  ivec2 px = ivec2(int(gl_FragCoord.x), int(uRes.y - gl_FragCoord.y));
  ivec2 cell = min(px / uCellPx, uGrid - 1);
  vec2 uvb = gl_FragCoord.xy/uRes;
  vec3 bloom = texture(uBloomT, uvb).rgb;
  vec2 v = uvb - 0.5;
  vec3 col = vec3(0.010,0.014,0.026)*(1.0 - 1.26*dot(v,v)) + bloom*uBloom*uGain;
  vec4 d = texelFetch(uCells, ivec2(cell.x, uGrid.y-1-cell.y), 0);
  if(d.a > 0.5){
    int g = clamp(int(d.a+0.5), 0, 94);
    ivec2 loc = px - cell*uCellPx;
    float cov = texelFetch(uAtlas, ivec2((g%16)*uCellPx.x + loc.x, (g/16)*uCellPx.y + loc.y), 0).r;
    col += d.rgb*cov*uGain*1.5;
  }
  col = 1.0 - exp(-col*1.30);
  col += (hh(gl_FragCoord.xy)-0.5)/255.;
  o = vec4(col,1.);
}"#;

pub const ATLAS_1X: &[u8] = include_bytes!("../assets/atlas_1x.r8");
pub const ATLAS_2X: &[u8] = include_bytes!("../assets/atlas_2x.r8");
pub const RAMP: &str = include_str!("../assets/ramp.txt");
pub const CELL: (i32, i32) = (10, 18);
/// Most hulls (ships + defenders) the scene draws in 3D.
pub const MAX_OBJS: usize = 64;

/// One 3D hull: centre + radius, heading (unit) + length factor, rgb + flags
/// (1 hovered, 2 engines lit, 4 dim).
pub type Obj = [[f32; 4]; 3];
/// Surface pattern painted on the spinning planet (symbols only, max 12 glyphs).
const WORD: &str = ".:+*~=o-^%#;";

/// Everything the shaders need for one frame.
pub struct Frame {
    pub t: f32,
    pub strength: f32,
    pub ptr: (f32, f32),
    pub ptr_amt: f32,
    pub trail: [[f32; 3]; 24],
    pub pulse: [f32; 3],
    pub pulse_col: [f32; 3],
    pub c: (f32, f32),
    pub r: f32,
    pub life: crate::sim::Life,
    pub atmo: f32,
    pub light: [f32; 3],
    pub n: [f32; 3],
    pub e1: [f32; 3],
    pub e2: [f32; 3],
    pub spin: f32,
    pub ring_t: f32,
    pub heat: [f32; 8],
    pub scorch: [f32; 8],
    pub bite: [f32; 9],
    pub ring: [f32; 3],
    pub pal: [[f32; 3]; 16],
    pub planet: [[f32; 3]; 3],
    pub ring_col: [f32; 3],
    pub txt: [i32; 200],
    pub txt_org: (i32, i32),
    /// opacity of the war report (it fades while it moves)
    pub txt_amt: f32,
    pub seed_org: (i32, i32),
    pub gain: f32,
    pub bloom: f32,
    pub bloom2: bool,
    pub upload: bool,
    // ---- 3D: camera, bodies (world units), live data for the system
    pub cam: crate::cam::Cam,
    pub star: [f32; 3],
    pub planet_p: [f32; 3],
    pub axis: [f32; 3],
    pub gate: [f32; 3],
    pub gate_n: [f32; 3],
    /// xyz + active
    pub moons: [[f32; 4]; 4],
    /// disk fill, io 0..1, crack
    pub moon_d: [[f32; 4]; 4],
    /// screen head xy, tail xy
    pub comets: [[f32; 4]; 2],
    pub comet_a: [f32; 2],
    pub cpu: f32,
    pub load: f32,
    pub procs: f32,
    pub zomb: f32,
    pub orbits: f32,
    pub nebula: f32,
    pub star_spin: f32,
    pub net: [f32; 2],
    pub objs: Vec<Obj>,
}

pub struct Gfx {
    pub gl: glow::Context,
    scene: glow::Program,
    compose: glow::Program,
    bloom_p: glow::Program,
    vao: glow::VertexArray,
    fbo: glow::Framebuffer,
    fbo_b: glow::Framebuffer,
    atlas: Option<glow::Texture>,
    cells: Option<glow::Texture>,
    bloom: Option<glow::Texture>,
    /// ship/defender hulls: 64 x 3 RGBA32F
    objs: Option<glow::Texture>,
    over: Option<glow::Texture>,
    /// uniform locations, looked up once from the shader source
    sl: HashMap<&'static str, glow::UniformLocation>,
    cl: HashMap<&'static str, glow::UniformLocation>,
    bl: HashMap<&'static str, glow::UniformLocation>,
    pub cols: i32,
    pub rows: i32,
    pub sc: i32,
    ramp: Vec<i32>,
    /// GPU timer queries (ping-pong, read a frame later so nothing ever waits)
    queries: [Option<glow::Query>; 2],
    pending: [bool; 2],
    qi: usize,
    /// GPU time measured since the last `take_gpu_ms` (sum ms, frames)
    gpu: (f32, u32),
}

/// f32 slice as bytes, for texture uploads.
fn bytemuck_f32(d: &[f32]) -> &[u8] {
    // SAFETY: f32 has no padding or invalid bit patterns; the byte view lives as long as `d`.
    unsafe { std::slice::from_raw_parts(d.as_ptr() as *const u8, std::mem::size_of_val(d)) }
}

/// Every `uniform` declared in `src`, by name.
fn uniforms(
    gl: &glow::Context,
    p: glow::Program,
    src: &'static str,
) -> HashMap<&'static str, glow::UniformLocation> {
    let mut m = HashMap::new();
    for st in src.lines().flat_map(|l| l.split(';')) {
        let Some(rest) = st.trim().strip_prefix("uniform ") else {
            continue;
        };
        let Some((_, names)) = rest.trim().split_once(' ') else {
            continue;
        };
        for n in names.split(',') {
            let n = n.trim();
            let n = n.split('[').next().unwrap_or(n);
            if let Some(l) = unsafe { gl.get_uniform_location(p, n) } {
                m.insert(n, l);
            }
        }
    }
    m
}

fn program(gl: &glow::Context, fs: &str) -> Result<glow::Program, String> {
    unsafe {
        let p = gl.create_program()?;
        for (kind, src) in [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, fs)] {
            let s = gl.create_shader(kind)?;
            gl.shader_source(s, src);
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                return Err(format!(
                    "shader compile failed:\n{}",
                    gl.get_shader_info_log(s)
                ));
            }
            gl.attach_shader(p, s);
        }
        gl.link_program(p);
        if !gl.get_program_link_status(p) {
            return Err(format!("link failed:\n{}", gl.get_program_info_log(p)));
        }
        Ok(p)
    }
}

impl Gfx {
    pub fn new(gl: glow::Context) -> Result<Gfx, String> {
        let scene = program(&gl, SCENE)?;
        let compose = program(&gl, COMPOSE)?;
        let bloom_p = program(&gl, BLOOM)?;
        let (vao, fbo, fbo_b) = unsafe {
            (
                gl.create_vertex_array()?,
                gl.create_framebuffer()?,
                gl.create_framebuffer()?,
            )
        };
        let ramp: Vec<i32> = RAMP
            .trim()
            .split(',')
            .filter_map(|v| v.parse().ok())
            .collect();
        let (sl, cl) = (uniforms(&gl, scene, SCENE), uniforms(&gl, compose, COMPOSE));
        let bl = uniforms(&gl, bloom_p, BLOOM);
        let queries = unsafe { [gl.create_query().ok(), gl.create_query().ok()] };
        Ok(Gfx {
            gl,
            scene,
            compose,
            bloom_p,
            vao,
            fbo,
            fbo_b,
            atlas: None,
            cells: None,
            bloom: None,
            objs: None,
            over: None,
            sl,
            cl,
            bl,
            queries,
            pending: [false; 2],
            qi: 0,
            gpu: (0.0, 0),
            cols: 0,
            rows: 0,
            sc: 1,
            ramp,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn tex(
        &self,
        ifmt: u32,
        w: i32,
        h: i32,
        fmt: u32,
        ty: u32,
        data: Option<&[u8]>,
        filt: (u32, u32),
    ) -> glow::Texture {
        let gl = &self.gl;
        unsafe {
            let t = gl.create_texture().expect("texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                ifmt as i32,
                w,
                h,
                0,
                fmt,
                ty,
                glow::PixelUnpackData::Slice(data),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filt.0 as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filt.1 as i32);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            t
        }
    }

    /// (Re)build size-dependent objects. `sc` = 1 or 2 (HiDPI).
    pub fn alloc(&mut self, cols: i32, rows: i32, sc: i32) {
        let gl = &self.gl;
        unsafe {
            for t in [
                self.atlas.take(),
                self.cells.take(),
                self.over.take(),
                self.bloom.take(),
                self.objs.take(),
            ]
            .into_iter()
            .flatten()
            {
                gl.delete_texture(t);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        }
        let atlas = if sc >= 2 { ATLAS_2X } else { ATLAS_1X };
        let (aw, ah) = (16 * CELL.0 * sc, 6 * CELL.1 * sc);
        self.atlas = Some(self.tex(
            glow::R8,
            aw,
            ah,
            glow::RED,
            glow::UNSIGNED_BYTE,
            Some(atlas),
            (glow::NEAREST, glow::NEAREST),
        ));
        self.cells = Some(self.tex(
            glow::RGBA16F,
            cols,
            rows,
            glow::RGBA,
            glow::FLOAT,
            None,
            (glow::LINEAR_MIPMAP_LINEAR, glow::LINEAR),
        ));
        self.bloom = Some(self.tex(
            glow::RGBA16F,
            cols,
            rows,
            glow::RGBA,
            glow::FLOAT,
            None,
            (glow::LINEAR, glow::LINEAR),
        ));
        self.objs = Some(self.tex(
            glow::RGBA32F,
            MAX_OBJS as i32,
            3,
            glow::RGBA,
            glow::FLOAT,
            None,
            (glow::NEAREST, glow::NEAREST),
        ));
        let zero = vec![0u8; (cols * rows * 4) as usize];
        self.over = Some(self.tex(
            glow::RGBA8,
            cols,
            rows,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            Some(&zero),
            (glow::NEAREST, glow::NEAREST),
        ));
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                self.cells,
                0,
            );
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                eprintln!("ascii-orbit: cell framebuffer incomplete");
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_b));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                self.bloom,
                0,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        (self.cols, self.rows, self.sc) = (cols, rows, sc);
    }

    /// Mean GPU ms per frame since the last call (0 if the driver has no timer queries).
    pub fn take_gpu_ms(&mut self) -> f32 {
        let (sum, n) = std::mem::take(&mut self.gpu);
        if n == 0 { 0.0 } else { sum / n as f32 }
    }

    fn time_begin(&mut self) {
        let Some(q) = self.queries[self.qi] else {
            return;
        };
        let gl = &self.gl;
        unsafe {
            if self.pending[self.qi]
                && gl.get_query_parameter_u32(q, glow::QUERY_RESULT_AVAILABLE) != 0
            {
                let ns = gl.get_query_parameter_u64(q, glow::QUERY_RESULT);
                self.gpu.0 += ns as f32 / 1e6;
                self.gpu.1 += 1;
            }
            gl.begin_query(glow::TIME_ELAPSED, q);
        }
    }

    fn time_end(&mut self) {
        if self.queries[self.qi].is_some() {
            unsafe { self.gl.end_query(glow::TIME_ELAPSED) };
            self.pending[self.qi] = true;
            self.qi ^= 1;
        }
    }

    pub fn render(&mut self, f: &Frame, overlay: &[u8], vw: i32, vh: i32) {
        self.time_begin();
        self.draw(f, overlay, vw, vh);
        self.time_end();
    }

    fn draw(&mut self, f: &Frame, overlay: &[u8], vw: i32, vh: i32) {
        let (cols, rows, sc) = (self.cols, self.rows, self.sc);
        let l = &f.life;
        let mut ramp = [0i32; 32];
        for (i, v) in ramp.iter_mut().enumerate() {
            *v = *self.ramp.get(i).or(self.ramp.last()).unwrap_or(&0);
        }
        let mut word = [0i32; 12];
        for (i, b) in WORD.bytes().enumerate() {
            word[i] = b as i32 - 32;
        }
        let mut seed = [0i32; 7];
        for (i, b) in b"init() ".iter().enumerate() {
            seed[i] = *b as i32 - 32;
        }
        let gl = &self.gl;
        let at = |n: &str| self.sl.get(n);
        let cat = |n: &str| self.cl.get(n);
        let bat = |n: &str| self.bl.get(n);
        let f1 = |n: &str, v: f32| unsafe { gl.uniform_1_f32(at(n), v) };
        let v3 = |n: &str, v: &[f32]| unsafe { gl.uniform_3_f32_slice(at(n), v) };
        let c = &f.cam;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.over);
            if f.upload {
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    cols,
                    rows,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(overlay)),
                );
            }
            // ---- pass 1: scene -> cell field
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.viewport(0, 0, cols, rows);
            gl.use_program(Some(self.scene));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_1_i32(at("uOver"), 0);
            gl.uniform_2_f32(at("uCell"), (CELL.0 * sc) as f32, (CELL.1 * sc) as f32);
            gl.uniform_2_i32(at("uGrid"), cols, rows);
            f1("uT", f.t);
            f1("uSpin", f.spin);
            f1("uRingT", f.ring_t);
            f1("uStrength", f.strength);
            gl.uniform_2_f32(at("uPtr"), f.ptr.0, f.ptr.1);
            f1("uPtrAmt", f.ptr_amt);
            v3("uTrail", f.trail.as_flattened());
            v3("uPulse", &f.pulse);
            v3("uPulseCol", &f.pulse_col);
            // camera + bodies
            v3("uEye", &c.eye);
            v3("uCR", &c.right);
            v3("uCU", &c.up);
            v3("uCF", &c.fwd);
            f1("uFoc", c.f);
            gl.uniform_2_f32(at("uCtr"), c.cx, c.cy);
            v3("uStarP", &f.star);
            v3("uPlanetP", &f.planet_p);
            v3("uAxis", &f.axis);
            v3("uGateP", &f.gate);
            v3("uGateN", &f.gate_n);
            gl.uniform_4_f32_slice(at("uMoon"), f.moons.as_flattened());
            gl.uniform_4_f32_slice(at("uMoonD"), f.moon_d.as_flattened());
            gl.uniform_4_f32_slice(at("uComet"), f.comets.as_flattened());
            gl.uniform_1_f32_slice(at("uCometA"), &f.comet_a);
            f1("uCpu", f.cpu);
            f1("uLoad", f.load);
            f1("uProcs", f.procs);
            f1("uZomb", f.zomb);
            f1("uOrbits", f.orbits);
            f1("uNebula", f.nebula);
            f1("uStarSpin", f.star_spin);
            gl.uniform_2_f32(at("uNet"), f.net[0], f.net[1]);
            // hulls -> a 64 x 3 float texture on unit 3 (row 0 pos, row 1 heading, row 2 colour)
            let n = f.objs.len().min(MAX_OBJS);
            let mut data = [0f32; MAX_OBJS * 3 * 4];
            for (i, o) in f.objs.iter().take(n).enumerate() {
                for (row, v) in o.iter().enumerate() {
                    data[(row * MAX_OBJS + i) * 4..][..4].copy_from_slice(v);
                }
            }
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, self.objs);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                MAX_OBJS as i32,
                3,
                glow::RGBA,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(Some(bytemuck_f32(&data))),
            );
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(at("uObj"), 3);
            gl.uniform_1_i32(at("uObjN"), n as i32);
            // planet (projected) + life
            gl.uniform_2_f32(at("uC"), f.c.0, f.c.1);
            f1("uR", f.r);
            f1("uRingReveal", l.ring);
            f1("uRingScale", l.scale);
            f1("uPlanetReveal", l.planet);
            f1("uDissolve", l.dissolve);
            f1("uFade", l.fade);
            f1("uSeedAmt", l.seed);
            f1("uTxtAmt", f.txt_amt);
            f1("uFlare", l.flare);
            f1("uCorrupt", l.corrupt);
            f1("uAtmo", f.atmo);
            v3("uL", &f.light);
            v3("uN", &f.n);
            v3("uE1", &f.e1);
            v3("uE2", &f.e2);
            gl.uniform_1_f32_slice(at("uHeat"), &f.heat);
            gl.uniform_1_f32_slice(at("uScorch"), &f.scorch);
            v3("uBite", &f.bite);
            v3("uRing", &f.ring);
            v3("uPal", f.pal.as_flattened());
            v3("uPlanetHi", &f.planet[0]);
            v3("uPlanetMid", &f.planet[1]);
            v3("uPlanetLo", &f.planet[2]);
            v3("uRingCol", &f.ring_col);
            gl.uniform_1_i32_slice(at("uRamp"), &ramp);
            gl.uniform_1_i32(at("uRampN"), self.ramp.len().clamp(1, 32) as i32);
            gl.uniform_1_i32_slice(at("uWord"), &word);
            gl.uniform_1_i32(at("uWordN"), WORD.len() as i32);
            gl.uniform_1_i32_slice(at("uTxt"), &f.txt);
            gl.uniform_2_i32(at("uTxtOrg"), f.txt_org.0, f.txt_org.1);
            gl.uniform_1_i32_slice(at("uSeed"), &seed);
            gl.uniform_2_i32(at("uSeedOrg"), f.seed_org.0, f.seed_org.1);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, self.cells);
            gl.generate_mipmap(glow::TEXTURE_2D);
            // ---- bloom, once per cell
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_b));
            gl.use_program(Some(self.bloom_p));
            gl.uniform_1_i32(bat("uCells"), 0);
            gl.uniform_2_f32(bat("uGridF"), cols as f32, rows as f32);
            gl.uniform_1_f32(bat("uBloom2"), if f.bloom2 { 1.0 } else { 0.0 });
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            // ---- pass 2: glyphs + bloom -> screen
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, vw, vh);
            gl.use_program(Some(self.compose));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.cells);
            gl.uniform_1_i32(cat("uCells"), 0);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, self.atlas);
            gl.uniform_1_i32(cat("uAtlas"), 1);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, self.bloom);
            gl.uniform_1_i32(cat("uBloomT"), 2);
            gl.uniform_2_f32(cat("uRes"), vw as f32, vh as f32);
            gl.uniform_2_i32(cat("uCellPx"), CELL.0 * sc, CELL.1 * sc);
            gl.uniform_2_i32(cat("uGrid"), cols, rows);
            gl.uniform_1_f32(cat("uGain"), f.gain);
            gl.uniform_1_f32(cat("uBloom"), f.bloom);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.active_texture(glow::TEXTURE0);
        }
    }

    /// RGBA8 rows, top row first.
    pub fn read(&self, w: i32, h: i32) -> Vec<u8> {
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe {
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(
                0,
                0,
                w,
                h,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut px)),
            );
        }
        let stride = (w * 4) as usize;
        let mut out = Vec::with_capacity(px.len());
        for row in px.chunks(stride).rev() {
            out.extend_from_slice(row);
        }
        out
    }
}
