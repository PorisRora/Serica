// SPDX-License-Identifier: GPL-3.0-or-later
// Legacy test adapter, not part of either library. Time ends at plan submission.
#include <serica/motion.hpp>
#include <serica/runtime_api.hpp>
#include <cstdint>
#include <cstring>
#include <ctime>
#include <iostream>
#include <fstream>
#include <memory>
#include <stdexcept>
#include <vector>
using namespace serica;
using namespace serica::psb;

extern "C" time_t __wrap_time(time_t* dest) {
    if (dest) *dest = 1700000000;
    return 1700000000;
}
static int64_t ns() {
    timespec value{};
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID,&value)!=0) throw std::runtime_error("clock");
    return value.tv_sec*1000000000ll+value.tv_nsec;
}
static uint64_t bits(double x) {
    uint64_t ret;
    std::memcpy(&ret,&x,sizeof ret);
    return ret;
}
struct Meter final : PsbFrameRenderer {
    int64_t a=0,b=0;
    int frame=0;
    void observe(const GpuFramePlan& plan) {
        const auto c=ns();
        uint64_t folded=0;
        size_t points=0;
        for (const auto& mesh:plan.meshes) for (const auto& v:mesh.vertices) {
            folded=((folded<<11)|(folded>>53)) ^ bits(v.x);
            folded=((folded<<7)|(folded>>57)) ^ bits(v.y);
            ++points;
        }
        std::cout<<frame++<<' '<<plan.ops.size()<<' '<<plan.meshes.size()<<' '<<folded<<' '
                 <<(b-a)<<' '<<(c-b)<<' '<<points<<'\n';
    }
    void render(const GpuFramePlan& plan,MutableRgbaPixels) override { observe(plan); }
    std::optional<RgbaImage> render_image(const GpuFramePlan& plan) override {
        observe(plan);
        return RgbaImage{};
    }
    PsbGpuStats stats() const override { return {}; }
};

int main(int argc,char** argv) try {
    if (argc!=2) throw std::runtime_error("model path");
    std::ifstream file(argv[1],std::ios::ate|std::ios::binary);
    const auto len=file.tellg();
    if (len<=0||len>(256<<20)) throw std::runtime_error("archive size");
    file.seekg(0);
    std::vector<uint8_t> bytes(static_cast<size_t>(len));
    if (!file.read(reinterpret_cast<char*>(bytes.data()),len)) throw std::runtime_error("read");
    PsbParseOptions options;
    options.accept_mdf=true;
    auto model=std::make_shared<const PsbModel>(read_psb_model(bytes,options,PsbAtlasStorage::decoded));
    auto meter=std::make_shared<Meter>();
    auto actor=make_psb_surface_producer(model,[]{return 0u;},meter);
    actor->set_framebuffer_size(1920,1080);
    auto& p=*actor->player();
    p.show();
    p.setBlinkEnabled(false);
    p.setScale(.86f,0,0);
    p.setCoord(-75,435,0,0);
    actor->progress(0);
    for (const auto& t:model->timelines) if(t.label==u8"待機") {
        p.playTimeline(u8"待機",3);
        break;
    }
    for(int i=0;i<132;i++){
        if(i%12==0){
            bool b=i%24==0;
            p.setVariable("face_talk",b?5:0,8,0);
            p.setVariable("head_LR",b?9:-10,11,0);
            p.setVariable("face_mouth",b?19:8,9,0);
        }
        meter->a=ns();
        actor->progress(1);
        meter->b=ns();
        actor->render_surface_image(1920,1080);
    }
    return meter->frame==132?0:1;
} catch(const std::exception& e) {
    std::cerr<<e.what()<<'\n';
    return 1;
}
