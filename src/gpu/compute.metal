#include <metal_stdlib>
using namespace metal;
struct Args { uint count,op,cols,inner; float scale,bias,quadratic; uint mask; };
kernel void compute(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                    device uint *c [[buffer(2)]], constant Args &p [[buffer(3)]],
                    uint i [[thread_position_in_grid]]) {
    if(i>=p.count) return;
    if(p.op==4) { c[i]=a[i]^p.mask; return; }
    float v=0;
    if(p.op==1) {
        for(uint j=0;j<p.inner;++j)
            v=fma(as_type<float>(a[(i/p.cols)*p.inner+j]),as_type<float>(b[j*p.cols+i%p.cols]),v);
    } else {
        float x=as_type<float>(a[i]);
        if(p.op==3) v=fma(fma(p.quadratic,x,p.scale),x,p.bias);
        else {
            float y=as_type<float>(b[i]);
            if(p.op==2) v=y>0 ? -x-sqrt(y) : -1;
            else v=fma(p.scale,x,y);
        }
    }
    c[i]=as_type<uint>(v);
}
