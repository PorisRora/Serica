// SPDX-License-Identifier: GPL-3.0-or-later
precision highp float;
#if __VERSION__ >= 300
in vec2 pos;
in vec2 tex;
in vec4 region;
out highp vec2 uv;
out highp vec4 icon;
#else
attribute vec2 pos;
attribute vec2 tex;
attribute vec4 region;
varying highp vec2 uv;
varying highp vec4 icon;
#endif
uniform vec2 canvas;
void main(){
  gl_Position=vec4(pos.x*2.0/canvas.x-1.0,1.0-pos.y*2.0/canvas.y,0.0,1.0);
  uv=tex; icon=region;
}
