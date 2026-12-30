// Two synthetic camera color bands outside the ROI make crop leakage visible.
@group(0) @binding(0) var camera: texture_storage_2d<rgba8unorm,write>;
@compute @workgroup_size(8,8)
fn fixture(@builtin(global_invocation_id) id:vec3u){
 let p=id.xy;
 if(any(p>=textureDimensions(camera))){return;}
 var rgb=vec3f(1.,0.,1.);
 if(p.x>=160u && p.x<1120u){
   rgb=vec3f(f32(p.x-160u)/959.,f32(p.y)/719.,64./255.);
 }
 textureStore(camera,vec2i(p),vec4f(rgb,1.));
}

struct Fit { origin:vec2u, span:vec2u, output_size:vec2u, active_size:vec2u }
@group(0) @binding(0) var input_frame:texture_2d<f32>;
@group(0) @binding(1) var linear_sampler:sampler;
@group(0) @binding(2) var<uniform> fit:Fit;
@group(0) @binding(3) var<storage,read_write> tensor:array<f32>;

@compute @workgroup_size(8,8)
fn letterbox(@builtin(global_invocation_id) id:vec3u){
 let p=id.xy;
 let size=fit.output_size;
 if(any(p>=size)){return;}
 let offset=(size-fit.active_size)/2u;
 var rgb=vec3f(114./255.);
 if(all(p>=offset) && all(p-offset<fit.active_size)){
   let loc=(vec2f(p-offset)+0.5)*vec2f(fit.span)/vec2f(fit.active_size);
   let uv=(vec2f(fit.origin)+clamp(loc,vec2f(0.5),vec2f(fit.span)-0.5))/vec2f(textureDimensions(input_frame));
   rgb=textureSampleLevel(input_frame,linear_sampler,uv,0.).rgb;
 }
 let index=p.y*size.x+p.x;
 let plane=size.x*size.y;
 tensor[index]=rgb.r;
 tensor[plane+index]=rgb.g;
 tensor[2u*plane+index]=rgb.b;
}
