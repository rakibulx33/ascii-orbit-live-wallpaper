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
uniform float uSpin, uRingT;     // planet rotation angle; ring particle clock (follows spin direction)
uniform vec2 uPtr; uniform float uPtrAmt;
uniform vec3 uTrail[24];
uniform vec3 uPulse; uniform vec3 uPulseCol;
uniform vec2 uC; uniform float uR;
uniform float uRingReveal, uRingScale, uPlanetReveal, uDissolve, uFade, uSeedAmt, uTxtAmt, uFlare, uCorrupt, uAtmo;
uniform vec3 uL, uN, uE1, uE2;
uniform float uHeat[8];
uniform float uScorch[8];
uniform vec3 uBite[3];   // memory-ring bites: angle, half width, depth
uniform vec3 uRing;              // mem used, cache, swap used (-1 = no swap)
uniform vec3 uPal[16];
uniform vec3 uPlanetHi, uPlanetMid, uPlanetLo, uRingCol;
uniform int uRamp[32]; uniform int uRampN;
uniform int uWord[12]; uniform int uWordN;
uniform int uTxt[200]; uniform ivec2 uTxtOrg;
uniform int uSeed[7]; uniform ivec2 uSeedOrg;

uint pcg(uint v){ uint s=v*747796405u+2891336453u; uint w=((s>>((s>>28u)+4u))^s)*277803737u; return (w>>22u)^w; }
float hsh(ivec2 p, int s){ return float(pcg(uint(p.x)*73856093u ^ pcg(uint(p.y)*19349663u + uint(s)*83492791u))) / 4294967295.0; }
float sat(float x){ return clamp(x,0.,1.); }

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
float heatAt(vec3 p){
  float th = atan(dot(p,uE2), dot(p,uE1)) - uSpin;
  float sf = mod(th+3.14159265, 6.2831853)/6.2831853*8. - 0.5;
  float s0 = floor(sf); int i0 = (int(s0)+8)%8;
  return mix(uHeat[i0], uHeat[(i0+1)%8], sf-s0);
}

float scorchAt(vec3 p){
  float th = atan(dot(p,uE2), dot(p,uE1)) - uSpin;
  float sf = mod(th+3.14159265, 6.2831853)/6.2831853*8. - 0.5;
  float s0 = floor(sf); int i0 = (int(s0)+8)%8;
  return mix(uScorch[i0], uScorch[(i0+1)%8], sf-s0);
}

void main(){
  ivec2 gc = ivec2(gl_FragCoord.xy);
  ivec2 cell = ivec2(gc.x, uGrid.y-1-gc.y);
  vec2 P = (vec2(cell)+0.5)*uCell;
  float t = uT;
  vec3 rgb = vec3(0.); int glyph = 0;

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

  // ---- geometry -------------------------------------------------------
  vec2 q = vec2(P.x-uC.x, uC.y-P.y);
  float R = uR;
  vec3 N = normalize(uN), L = normalize(uL);
  float dsph = length(q);
  bool inDisk = dsph < R;
  float zs = inDisk ? sqrt(R*R-dsph*dsph) : 0.;
  vec3 Pw = vec3(q, -(N.x*q.x + N.y*q.y)/N.z);
  float rr = length(Pw)/uRingScale;
  float u = (rr - 1.32*R)/(1.10*R);
  u += (0.030*sin(dm*0.07 - t*9.)*exp(-dm/210.)*uPtrAmt + 0.02*pulse*sin(dm*0.2))*uStrength;
  float revealR = uRingReveal*2.7*R*uRingScale;
  float ringVis = 1.0 - smoothstep(revealR-60., revealR+20., length(Pw));
  // memory bands: [0,used] app memory, then cache, then free (faint)
  float used = uRing.x, cache = uRing.y;
  float band = u < used ? 1.0 : (u < used+cache ? 0.62 : 0.16);
  float dens = ringDensity(u)*ringVis*band;
  if(u < used){   // leeches bite segments out of the used-memory band
    float ra = atan(dot(Pw,uE2), dot(Pw,uE1));
    for(int i=0;i<3;i++){
      vec3 bt = uBite[i];
      if(bt.z > 0.){ float dd = abs(mod(ra-bt.x+3.14159265, 6.2831853)-3.14159265); dens *= 1.0 - bt.z*(1.0-smoothstep(bt.y*0.5, bt.y, dd))*(0.85+0.15*sin(t*2.+float(i))); }
    }
  }
  // swap: a thin outer ring, hotter as it fills
  float swapD = 0.;
  if(uRing.z >= 0. && u > 1.07 && u < 1.15) swapD = (0.30 + 0.55*uRing.z) * smoothstep(1.07,1.09,u) * (1.0-smoothstep(1.13,1.15,u)) * ringVis;
  dens = max(dens, swapD);
  bool ringFront = Pw.z > zs;
  bool ringHit = dens > 0.02 && (!inDisk || ringFront);
  bool planetHit = inDisk && !ringHit;

  if(ringHit){
    float theta = atan(Pw.y, Pw.x);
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
    vec3 n = vec3(q, zs)/R;
    float diff = dot(n, L);
    float lit = pow(sat((diff+0.30)/1.30), 0.8);
    float s = dot(n, N);
    float tt = s*0.5+0.5;
    float bnd = 0.5+0.5*sin(tt*23. + 1.6*sin(tt*9.) + 0.35*sin(t*0.25+tt*5.));
    vec3 mag = mix(uPlanetLo, vec3(0.86,0.26,0.62), 0.6);
    vec3 c = mix(uPlanetHi, uPlanetMid, smoothstep(0.0,0.4,tt));
    c = mix(c, mix(uPlanetLo,mag,bnd), smoothstep(0.35,0.62,tt)*(0.55+0.45*bnd));
    c = mix(c, mix(uPlanetMid, uPlanetHi, 0.3), smoothstep(0.70,1.0,tt));
    // longitude on the spinning surface: the planet turns about its own axis
    float lon = atan(dot(n,uE2), dot(n,uE1)) - uSpin;
    float land = sin(lon*3. + 1.7*sin(s*4.)) * sin(s*5. + lon*2.);   // drifting continents and storms
    c *= 0.84 + 0.24*land;
    // CPU heat: each longitude wedge is a group of cores
    float heat = heatAt(n*R);
    c = mix(c*0.8, vec3(1.0,0.30,0.12), heat*heat*0.7) + vec3(1.0,0.85,0.6)*pow(heat,4.)*0.5;
    float sc = scorchAt(n*R);
    c = mix(c, vec3(0.10,0.03,0.02), sc*0.5);   // hogs char their core wedge
    float ringSh = 0.;
    float dn = dot(L,N);
    if(abs(dn)>0.02){
      float tq = -dot(n*R,N)/dn;
      if(tq>0.){ vec3 I = n*R + tq*L; float uu=(length(I)/uRingScale-1.32*R)/(1.10*R); ringSh = ringDensity(uu)*0.75; }
    }
    float limbW = 0.30;
    float br = (0.16 + 0.95*lit)*(1.0-ringSh)*(0.62+0.38*sqrt(n.z));
    br *= 1.0 + 0.9*excite + 0.6*heat;
    // the text is painted on the surface: it turns with the planet and bunches up at the limb
    int wi = int(floor(lon/6.2831853*float(uWordN)*20.)) + int(floor(s*9.))*3;
    wi = (wi % uWordN + uWordN) % uWordN;
    glyph = uWord[wi];
    if((excite>0.5 || heat>0.85) && glyph>=65) glyph -= 32;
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
    if(sc > 0.02 && hsh(cell, int(t*3.)+21) < sc*0.45) glyph = 35-32;
    vec3 col = c*br;
    col *= 1.0 - 0.3*sc*(0.5+0.5*sin(t*3.+float(cell.x)*0.7));
    col = mix(col, uPal[3]*br*0.7, uCorrupt*0.45);
    col = mix(col, vec3(0.8,0.2,0.12)*br*0.6, uDissolve*0.7);
    col *= 1.0 - 0.82*uDissolve;
    col = mix(col, vec3(1.0)*1.4, scan*0.9);
    col *= (rv>0.01 || scan>0.05) ? 1.0 : 0.0;
    rgb = col*uFade;
  } else {
    float h = hsh(cell, 11);
    if(h > 0.986){
      float tw = 0.5+0.5*sin(t*(0.6+h*40.) + h*90.);
      glyph = (h>0.995 ? 43 : (h>0.991 ? 58 : 46)) - 32;
      rgb = vec3(0.34,0.46,0.70)*(0.10+0.22*tw);
    }
    // atmosphere: network traffic flows around the limb
    float alt = (dsph - R)/R;
    if(alt > 0. && alt < 0.14 && uAtmo > 0.01){
      float flow = hsh(ivec2(int(atan(q.y,q.x)*40. + t*(1.+2.5*uAtmo)), int(alt*60.)), 31);
      if(flow < uAtmo*0.7*(1.0-alt/0.14)){ glyph = (flow < uAtmo*0.25 ? 58 : 46) - 32; rgb = mix(uRingCol, vec3(0.6,1.0,0.9), 0.5)*(0.25+0.6*uAtmo)*uFade; }
    }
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
  if(og > 0 && uFade > 0.05){ glyph = og; rgb = uPal[int(ov.g*255.+0.5)]*ov.b*1.25*mix(1.0, 0.5, uDissolve); }
  ivec2 sc = cell - uSeedOrg;
  if(sc.y==0 && sc.x>=0 && sc.x<7 && uSeedAmt>0.01){ glyph=uSeed[sc.x]; rgb=vec3(0.62,0.86,1.0)*uSeedAmt*(0.75+0.25*sin(t*6.)); }
  ivec2 tc = cell - uTxtOrg;
  if(tc.x>=0 && tc.x<40 && tc.y>=0 && tc.y<5){
    int g = uTxt[tc.y*40+tc.x];
    if(g>0){
      vec3 cc = tc.y==0 ? vec3(0.45,0.80,1.0) : tc.y==3 ? uPal[1]*0.9 : tc.y==4 ? uPal[3]*0.8 : vec3(0.30,0.42,0.60);
      glyph=g; rgb = cc*uTxtAmt*(1.0+0.6*excite);
    }
  }
  outC = vec4(rgb, float(glyph));
}"#;

pub const COMPOSE: &str = r#"#version 330 core
out vec4 o;
uniform sampler2D uCells; uniform sampler2D uAtlas;
uniform vec2 uRes; uniform ivec2 uCellPx; uniform ivec2 uGrid; uniform float uGain, uBloom, uBloom2;
float hh(vec2 p){ return fract(sin(dot(p, vec2(12.9898,78.233)))*43758.5453); }
void main(){
  ivec2 px = ivec2(int(gl_FragCoord.x), int(uRes.y - gl_FragCoord.y));
  ivec2 cell = min(px / uCellPx, uGrid - 1);
  vec2 uvb = gl_FragCoord.xy/uRes;
  vec3 bloom = 0.6*textureLod(uCells, uvb, 1.5).rgb;
  if(uBloom2 > 0.) bloom += 0.4*textureLod(uCells, uvb, 3.2).rgb;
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
    pub seed_org: (i32, i32),
    pub gain: f32,
    pub bloom: f32,
    pub bloom2: bool,
    pub upload: bool,
}

pub struct Gfx {
    pub gl: glow::Context,
    scene: glow::Program,
    compose: glow::Program,
    vao: glow::VertexArray,
    fbo: glow::Framebuffer,
    atlas: Option<glow::Texture>,
    cells: Option<glow::Texture>,
    over: Option<glow::Texture>,
    locs: HashMap<(u32, &'static str), Option<glow::UniformLocation>>,
    pub cols: i32,
    pub rows: i32,
    pub sc: i32,
    ramp: Vec<i32>,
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
        let (vao, fbo) = unsafe { (gl.create_vertex_array()?, gl.create_framebuffer()?) };
        let ramp: Vec<i32> = RAMP
            .trim()
            .split(',')
            .filter_map(|v| v.parse().ok())
            .collect();
        Ok(Gfx {
            gl,
            scene,
            compose,
            vao,
            fbo,
            atlas: None,
            cells: None,
            over: None,
            locs: HashMap::new(),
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
            for t in [self.atlas.take(), self.cells.take(), self.over.take()]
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
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        (self.cols, self.rows, self.sc) = (cols, rows, sc);
    }

    fn loc(&mut self, p: glow::Program, name: &'static str) -> Option<glow::UniformLocation> {
        let gl = &self.gl;
        *self
            .locs
            .entry((p.0.get(), name))
            .or_insert_with(|| unsafe { gl.get_uniform_location(p, name) })
    }

    pub fn render(&mut self, f: &Frame, overlay: &[u8], vw: i32, vh: i32) {
        let (cols, rows, sc) = (self.cols, self.rows, self.sc);
        let p = self.scene;
        let u = |s: &mut Self, n: &'static str| s.loc(p, n);
        let l = &f.life;
        let ramp = {
            let mut r = [0i32; 32];
            for (i, v) in r.iter_mut().enumerate() {
                *v = *self.ramp.get(i).or(self.ramp.last()).unwrap_or(&0);
            }
            r
        };
        let mut word = [0i32; 12];
        for (i, b) in WORD.bytes().enumerate() {
            word[i] = b as i32 - 32;
        }
        let seed: [i32; 7] = {
            let mut s = [0i32; 7];
            for (i, b) in b"init() ".iter().enumerate() {
                s[i] = *b as i32 - 32;
            }
            s
        };
        let flat = |a: &[[f32; 3]]| -> Vec<f32> { a.iter().flatten().copied().collect() };
        // uniform locations first (needs &mut self), then GL calls
        let names = [
            "uOver",
            "uCell",
            "uGrid",
            "uT",
            "uStrength",
            "uPtr",
            "uPtrAmt",
            "uTrail",
            "uPulse",
            "uPulseCol",
            "uC",
            "uR",
            "uRingReveal",
            "uRingScale",
            "uSpin",
            "uRingT",
            "uPlanetReveal",
            "uDissolve",
            "uFade",
            "uSeedAmt",
            "uTxtAmt",
            "uFlare",
            "uCorrupt",
            "uAtmo",
            "uL",
            "uN",
            "uE1",
            "uE2",
            "uHeat",
            "uScorch",
            "uBite",
            "uRing",
            "uPal",
            "uPlanetHi",
            "uPlanetMid",
            "uPlanetLo",
            "uRingCol",
            "uRamp",
            "uRampN",
            "uWord",
            "uWordN",
            "uTxt",
            "uTxtOrg",
            "uSeed",
            "uSeedOrg",
        ];
        let locs: Vec<Option<glow::UniformLocation>> = names.iter().map(|n| u(self, n)).collect();
        let at = |n: &str| locs[names.iter().position(|x| *x == n).unwrap()].as_ref();
        let cp = self.compose;
        let cnames = [
            "uCells", "uAtlas", "uRes", "uCellPx", "uGrid", "uGain", "uBloom", "uBloom2",
        ];
        let clocs: Vec<Option<glow::UniformLocation>> =
            cnames.iter().map(|n| self.loc(cp, n)).collect();
        let cat = |n: &str| clocs[cnames.iter().position(|x| *x == n).unwrap()].as_ref();
        let gl = &self.gl;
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
            gl.use_program(Some(p));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_1_i32(at("uOver"), 0);
            gl.uniform_2_f32(at("uCell"), (CELL.0 * sc) as f32, (CELL.1 * sc) as f32);
            gl.uniform_2_i32(at("uGrid"), cols, rows);
            gl.uniform_1_f32(at("uT"), f.t);
            gl.uniform_1_f32(at("uSpin"), f.spin);
            gl.uniform_1_f32(at("uRingT"), f.ring_t);
            gl.uniform_1_f32(at("uStrength"), f.strength);
            gl.uniform_2_f32(at("uPtr"), f.ptr.0, f.ptr.1);
            gl.uniform_1_f32(at("uPtrAmt"), f.ptr_amt);
            gl.uniform_3_f32_slice(at("uTrail"), &flat(&f.trail));
            gl.uniform_3_f32(at("uPulse"), f.pulse[0], f.pulse[1], f.pulse[2]);
            gl.uniform_3_f32(
                at("uPulseCol"),
                f.pulse_col[0],
                f.pulse_col[1],
                f.pulse_col[2],
            );
            gl.uniform_2_f32(at("uC"), f.c.0, f.c.1);
            gl.uniform_1_f32(at("uR"), f.r);
            gl.uniform_1_f32(at("uRingReveal"), l.ring);
            gl.uniform_1_f32(at("uRingScale"), l.scale);
            gl.uniform_1_f32(at("uPlanetReveal"), l.planet);
            gl.uniform_1_f32(at("uDissolve"), l.dissolve);
            gl.uniform_1_f32(at("uFade"), l.fade);
            gl.uniform_1_f32(at("uSeedAmt"), l.seed);
            gl.uniform_1_f32(at("uTxtAmt"), 0.9);
            gl.uniform_1_f32(at("uFlare"), l.flare);
            gl.uniform_1_f32(at("uCorrupt"), l.corrupt);
            gl.uniform_1_f32(at("uAtmo"), f.atmo);
            gl.uniform_3_f32_slice(at("uL"), &f.light);
            gl.uniform_3_f32_slice(at("uN"), &f.n);
            gl.uniform_3_f32_slice(at("uE1"), &f.e1);
            gl.uniform_3_f32_slice(at("uE2"), &f.e2);
            gl.uniform_1_f32_slice(at("uHeat"), &f.heat);
            gl.uniform_1_f32_slice(at("uScorch"), &f.scorch);
            gl.uniform_3_f32_slice(at("uBite"), &f.bite);
            gl.uniform_3_f32_slice(at("uRing"), &f.ring);
            gl.uniform_3_f32_slice(at("uPal"), &flat(&f.pal));
            gl.uniform_3_f32_slice(at("uPlanetHi"), &f.planet[0]);
            gl.uniform_3_f32_slice(at("uPlanetMid"), &f.planet[1]);
            gl.uniform_3_f32_slice(at("uPlanetLo"), &f.planet[2]);
            gl.uniform_3_f32_slice(at("uRingCol"), &f.ring_col);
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
            // ---- pass 2: glyphs + bloom -> screen
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, vw, vh);
            gl.use_program(Some(cp));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.cells);
            gl.uniform_1_i32(cat("uCells"), 0);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, self.atlas);
            gl.uniform_1_i32(cat("uAtlas"), 1);
            gl.uniform_2_f32(cat("uRes"), vw as f32, vh as f32);
            gl.uniform_2_i32(cat("uCellPx"), CELL.0 * sc, CELL.1 * sc);
            gl.uniform_2_i32(cat("uGrid"), cols, rows);
            gl.uniform_1_f32(cat("uGain"), f.gain);
            gl.uniform_1_f32(cat("uBloom"), f.bloom);
            gl.uniform_1_f32(cat("uBloom2"), if f.bloom2 { 1.0 } else { 0.0 });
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
