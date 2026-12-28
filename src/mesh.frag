#ifdef COHERENT_FETCH
#extension GL_EXT_shader_framebuffer_fetch : require
#endif
// SPDX-License-Identifier: GPL-3.0-or-later
precision highp float;
precision highp int;
#if __VERSION__ >= 300
in highp vec2 uv;
in highp vec4 icon;
layout(location=0) inout highp vec4 layerColor;
#define SAMPLE texture
#define DESTINATION layerColor
#define OUTPUT layerColor
#else
varying highp vec2 uv;
varying highp vec4 icon;
#define SAMPLE texture2D
#define DESTINATION gl_LastFragData[0]
#define OUTPUT gl_FragColor
#endif
uniform vec4 gain;
uniform vec2 atlasSize,canvas;
uniform float grey,alpha;
uniform bool maskDraw,smoothPixels,nativeFilter;
uniform int mode,clipCount;
uniform highp sampler2D atlas,m0,m1,m2,m3;
#ifndef COHERENT_FETCH
uniform highp sampler2D backdrop;
#endif
float mixChannel(float d,float s,float luma){
  if(mode==3)return d*s;
  if(mode==4)return 1.0-(1.0-d)*(1.0-s);
  if(mode==256)return min(1.0,d+s);
  if(mode==257)return max(0.0,d+s-1.0);
  if(mode==258)return d<0.5?2.0*d*s:1.0-2.0*(1.0-d)*(1.0-s);
  if(mode==259)return s<0.5?2.0*d*s:1.0-2.0*(1.0-d)*(1.0-s);
  if(mode==260){
    float exponent=s>0.5?0.5/s:2.0*(1.0-s);
    return d==0.0?(exponent==0.0?1.0:0.0):pow(d,exponent);
  }
  if(mode==261)return s<1.0?min(1.0,d/(1.0-s)):1.0;
  if(mode==262)return s>0.0?1.0-min(1.0,(1.0-d)/s):0.0;
  if(mode==263)return max(d,s);
  if(mode==264)return min(d,s);
  if(mode==265)return abs(d-s);
  if(mode==266)return d+s-2.0*d*s;
  if(mode==267)return luma*s;
  return s;
}
vec4 sampleIcon(){
  // The rectangle is constant on each triangle. Quantize the interpolated
  // attribute, never the UV itself. It holds integers no larger than 8192.
  vec4 tile=floor(icon+0.5);
  vec2 p=clamp(uv,0.0,1.0)*tile.zw;
  if(!smoothPixels){
    return SAMPLE(atlas,(tile.xy+min(floor(p),tile.zw-1.0)+0.5)/atlasSize);
  }
  if(nativeFilter)return SAMPLE(atlas,(tile.xy+p)/atlasSize);
  vec2 at=clamp(tile.xy+p-0.5,vec2(0.0),atlasSize-1.0);
  vec2 lo=floor(at), f=at-lo,hi=min(lo+1.0,atlasSize-1.0);
  lo=(lo+0.5)/atlasSize;hi=(hi+0.5)/atlasSize;
  return mix(mix(SAMPLE(atlas,lo),SAMPLE(atlas,vec2(hi.x,lo.y)),f.x),
             mix(SAMPLE(atlas,vec2(lo.x,hi.y)),SAMPLE(atlas,hi),f.x),f.y);
}
void main(){
  vec4 src=sampleIcon();
  vec2 screen=gl_FragCoord.xy/canvas;
  float cov=alpha;
  if(clipCount>0)cov*=SAMPLE(m0,screen).r;
  if(clipCount>1)cov*=SAMPLE(m1,screen).r;
  if(clipCount>2)cov*=SAMPLE(m2,screen).r;
  if(clipCount>3)cov*=SAMPLE(m3,screen).r;
#ifdef COHERENT_FETCH
  vec4 dest=DESTINATION;
#else
  vec4 dest=SAMPLE(backdrop,screen);
#endif
  float sa=clamp(src.a*gain.a*cov,0.0,1.0);
  vec4 result=dest;
  if(maskDraw){
    result=vec4(dest.r+(1.0-dest.r)*sa,0.0,0.0,0.0);
  }else if(sa>0.0){
    vec3 coeff=vec3(0.298912,0.586611,0.114478);
    vec3 s=min(vec3(1.0),mix(src.rgb,vec3(dot(src.rgb,coeff)),grey)*gain.rgb);
    if(mode==1) result.rgb+=s*sa;
    else if(mode==2) result.rgb-=s*sa;
    else if(mode==0){
      float a=sa+dest.a*(1.0-sa);
      vec3 effective=(1.0-dest.a)*s+dest.a*s;
      result=vec4((sa*effective+dest.a*(1.0-sa)*dest.rgb)/a,a);
    }else{
      float l=dot(dest.rgb,coeff);
      vec3 b=vec3(mixChannel(dest.r,s.r,l),mixChannel(dest.g,s.g,l),mixChannel(dest.b,s.b,l));
      result.rgb=mix(dest.rgb,b,sa);
    }
  }
  OUTPUT=floor(clamp(result,0.0,1.0)*255.0+0.5)/255.0;
}
