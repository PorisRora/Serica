// SPDX-License-Identifier: GPL-3.0-or-later
// Linux-only test process for the sibling Serica implementation.
// Never link this translation unit or the oracle library into a shipping target.
#include <serica/motion.hpp>
#include "psb_compositor.hpp"
#include "psb_state.hpp"
#include <algorithm>
#include <array>
#include <cstdint>
#include <ctime>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <limits>
#include <locale>
#include <memory>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

using namespace serica;
namespace ps = serica::psb;
namespace st = serica::psb::state;

// One process per model keeps the first blink seed and wind sequence stable.
extern "C" std::time_t __wrap_time(std::time_t* dest) {
    constexpr std::time_t epoch = 1700000000;
    if (dest) *dest = epoch;
    return epoch;
}

namespace {
using Bytes = std::vector<std::uint8_t>;
using U32 = std::uint32_t;
constexpr std::size_t cap = 128u << 20;
void require(bool ok,const char* detail) {
    if (!ok) throw std::runtime_error(detail);
}
void send(const void* data,std::size_t size) {
    require(size <= cap,"comparison section budget");
    const U32 n = static_cast<U32>(size);
    std::cout.write(reinterpret_cast<const char*>(&n),sizeof(n));
    if (size) std::cout.write(static_cast<const char*>(data),static_cast<std::streamsize>(size));
    require(bool(std::cout),"broken comparison pipe");
}
template<class C> void send(const C& v) {
    send(v.data(),v.size()*sizeof(typename C::value_type));
}
std::shared_ptr<const PsbModel> load(const char* path) {
    std::ifstream in(path,std::ios::binary|std::ios::ate);
    const auto size = in.tellg();
    require(size > 0 && size <= 256*1024*1024,"invalid comparison archive");
    Bytes bytes(static_cast<std::size_t>(size));
    in.seekg(0);
    require(bool(in.read(reinterpret_cast<char*>(bytes.data()),size)),"comparison read failed");
    PsbParseOptions options;
    options.accept_mdf = true;
    return std::make_shared<const PsbModel>(read_psb_model(bytes,options,PsbAtlasStorage::decoded));
}
struct Observer final : PsbFrameRenderer {
    ps::Pose pose;
    bool captured = false;
    bool supports_current_target() const noexcept override { return true; }
    void render_current(const std::shared_ptr<const PsbModel>&,const ps::Pose& value) override {
        pose = value;
        captured = true;
    }
    void render(const ps::GpuFramePlan&,MutableRgbaPixels) override {
        throw std::logic_error("unexpected surface call");
    }
    PsbGpuStats stats() const override { return {}; }
};
PsbValue numbers(std::initializer_list<double> values) {
    auto a = st::list();
    for (double v:values) a.array.push_back(st::number(v));
    return a;
}
void observe(EmotePlayer& player,const ps::Pose& pose,const PsbModel& model) {
    auto root = st::object();
    auto& map = root.object;
    map["status"] = numbers({double(player.isAnimating()),double(player.isModified()),
        double(player.isHidden()),double(player.getBlinkEnabled()),double(player.getColor()),
        double(player.getQueuing()),double(player.countVariables()),double(player.countMainTimelines()),
        double(player.countDiffTimelines())});
    auto tracks = st::list();
    for (U32 i=0;i<player.countPlayingTimelines();++i) {
        const auto label = player.getPlayingTimelineLabelAt(i).value_or("");
        auto item = st::list();
        item.array = {st::text(label),st::number(player.getPlayingTimelineFlagsAt(i)),
                      st::number(player.getTimelineBlendRatio(label.c_str())),
                      st::number(player.isLoopTimeline(label.c_str())),
                      st::number(player.getTimelineTotalFrameCount(label.c_str()))};
        tracks.array.push_back(std::move(item));
    }
    map["playing"] = std::move(tracks);
    map["transform"] = numbers({pose.x,pose.y,pose.scale,pose.mesh_ratio,pose.rot,pose.grayscale,
        pose.color[0],pose.color[1],pose.color[2],pose.color[3],double(pose.smoothing),player.getOuterRot()});
    auto visible = st::object(), logical = st::object(), points = st::object();
    for (const auto& [key,v]:pose.variables) {
        visible.object.emplace(key,st::number(v));
        logical.object.emplace(key,st::number(player.getVariable(key.c_str())));
    }
    for (const auto& [key,p]:ps::point_shapes(model,pose))
        points.object.emplace(key,numbers({p[0],p[1]}));
    map["pose"] = std::move(visible);
    map["logical"] = std::move(logical);
    map["points"] = std::move(points);
    send(ps::encode_state(root));
}
void geometry(const ps::GpuFramePlan& frame) {
    auto size = [](std::size_t n) { return static_cast<U32>(n); };
    std::vector<U32> topology{
        frame.width,frame.height,frame.mask_count,U32(frame.smoothing),
        frame.clear[0],frame.clear[1],frame.clear[2],frame.clear[3],
        size(frame.atlases.size()),size(frame.meshes.size()),size(frame.ops.size())};
    for (const auto& a:frame.atlases)
        topology.insert(topology.end(),{a->chunk_index,a->width,a->height});
    for (const auto& op:frame.ops)
        topology.insert(topology.end(),{U32(op.kind),op.mask,op.mesh});
    std::vector<double> material,xy,uv,filters;
    Bytes colors;
    for (const auto& m:frame.meshes) {
        topology.insert(topology.end(),{m.atlas,m.left,m.top,m.width,m.height,m.grid.x,m.grid.y,
            m.blend_mode,size(m.vertices.size()),size(m.clips.size()),size(m.vertex_colors.size()),
            size(m.spatial_passes.size())});
        topology.insert(topology.end(),m.clips.begin(),m.clips.end());
        material.insert(material.end(),m.gain.begin(),m.gain.end());
        material.insert(material.end(),{m.grayscale,m.opacity});
        for (const auto& v:m.vertices) {
            xy.push_back(v.x); xy.push_back(v.y);
            uv.push_back(v.u); uv.push_back(v.v);
        }
        for (const auto& c:m.vertex_colors) colors.insert(colors.end(),c.begin(),c.end());
        for (const auto& pass:m.spatial_passes) {
            auto corner = pass.mosaic_corner.value_or(std::array<bool,2>{});
            topology.insert(topology.end(),{pass.left,pass.top,pass.right,pass.bottom,
                U32(pass.mosaic_corner.has_value()),U32(corner[0]),U32(corner[1]),
                pass.blur_kernel,U32(pass.vertical)});
            filters.insert(filters.end(),{pass.mosaic_cell,pass.mosaic_phase[0],pass.mosaic_phase[1]});
        }
    }
    send(topology);
    send(material);
    send(xy);
    send(uv);
    send(colors);
    send(filters);
    send(&frame.coverage_work,sizeof(frame.coverage_work));
}
void sample(const std::shared_ptr<const PsbModel>& model,EmotePlayer& p,Observer& observer,
            U32 width,U32 height,bool pixels) {
    require(width && height && width<=4096 && height<=4096,"invalid probe viewport");
    observer.captured = false;
    p.render();
    require(observer.captured,"unavailable evaluated pose");
    const auto& pose = observer.pose;
    std::cout.write("SDC1",4);
    send(capture_psb_player(p));
    observe(p,pose,*model);
    geometry(ps::prepare_gpu_frame(model,pose,width,height));
    if (pixels) {
        constexpr std::size_t pad = 28;
        const std::size_t row = 4u*width, pitch = row+pad;
        Bytes data(pitch*height,0xab);
        ps::composite_serial(*model,pose,{data.data(),data.size(),pitch,width,height});
        for (U32 y=0;y<height;++y) {
            const auto* tail = data.data()+pitch*y+row;
            require(std::all_of(tail,tail+pad,[](std::uint8_t c){return c==0xab;}),"legacy RGBA row padding");
        }
        U32 n = static_cast<U32>(row*height);
        std::cout.write(reinterpret_cast<const char*>(&n),sizeof(n));
        for (U32 y=0;y<height;++y)
            std::cout.write(reinterpret_cast<const char*>(data.data()+pitch*y),static_cast<std::streamsize>(row));
    } else { send(nullptr,0); }
    std::cout.flush();
    require(bool(std::cout),"failed frame write");
}
template<class... Args> void read(std::istringstream& input,Args&... args) {
    require(bool((input >> ... >> args)),"invalid comparison command");
}
void run(const char* path) {
    const auto model = load(path);
    const auto observer = std::make_shared<Observer>();
    auto producer = make_psb_surface_producer(model,[]{return 0u;},observer);
    auto& p = *producer->player();
    std::string line,checkpoint;
    while (std::getline(std::cin,line)) {
        require(line.size()<=16384,"comparison command length");
        std::istringstream in(line);
        std::string cmd,name;
        float x=0,y=0,d=0,e=0;
        U32 count=0;
        read(in,cmd);
        if (cmd=="quit") return;
        if (cmd=="frame") {
            U32 w=0,h=0;
            read(in,w,h,count);
            sample(model,p,*observer,w,h,count!=0);
        } else if (cmd=="show") p.show();
        else if (cmd=="blink") { read(in,count); p.setBlinkEnabled(count!=0); }
        else if (cmd=="scale") { read(in,x,d,e); p.setScale(x,d,e); }
        else if (cmd=="coord") { read(in,x,y,d,e); p.setCoord(x,y,d,e); }
        else if (cmd=="rot") { read(in,x,d,e); p.setRot(x,d,e); }
        else if (cmd=="gray") { read(in,x,d,e); p.setGrayscale(x,d,e); }
        else if (cmd=="color") { read(in,count,d,e); p.setColor(count,d,e); }
        else if (cmd=="var") {
            require(bool(in >> std::quoted(name)),"missing variable name");
            read(in,x,d,e);
            p.setVariable(name.c_str(),x,d,e);
        } else if (cmd=="play") {
            require(bool(in >> std::quoted(name)),"missing timeline name");
            read(in,count);
            p.playTimeline(name.c_str(),count);
        } else if (cmd=="fade") {
            require(bool(in >> std::quoted(name)),"missing fade label");
            read(in,d,e);
            p.fadeOutTimeline(name.c_str(),d,e);
        } else if (cmd=="tick") { read(in,d); producer->progress(d); }
        else if (cmd=="step") p.step();
        else if (cmd=="skip") p.skip();
        else if (cmd=="pass") p.pass();
        else if (cmd=="save") checkpoint = capture_psb_player(p);
        else if (cmd=="load") {
            require(!checkpoint.empty(),"no checkpoint");
            restore_psb_player(p,checkpoint);
            require(checkpoint==capture_psb_player(p),"legacy save round trip");
        } else if (cmd=="reject") {
            const auto good = capture_psb_player(p);
            bool failed = false;
            try { restore_psb_player(p,std::string_view(good).substr(0,good.size()-1)); }
            catch (const std::exception&) { failed=true; }
            require(failed && good==capture_psb_player(p),"legacy restore rollback");
        } else if (cmd=="peer") {
            read(in,count);
            require(count>=9 && count<=8u*1024u*1024u,"invalid peer state length");
            std::string data(count,'\0');
            require(bool(std::cin.read(data.data(),count)),"incomplete peer state");
            restore_psb_player(p,data);
        } else throw std::runtime_error("unknown comparison command");
    }
    throw std::runtime_error("incomplete comparison sequence");
}
} // namespace

int main(int argc,char** argv) {
    try {
        const U32 one = 1;
        require(argc==2,"expected a single model path");
        require(*reinterpret_cast<const unsigned char*>(&one)==1 &&
            std::numeric_limits<double>::is_iec559 && sizeof(double)==8,"expected little-endian IEEE host");
        std::locale::global(std::locale::classic());
        std::ios::sync_with_stdio(false);
        std::cin.tie(nullptr);
        run(argv[1]);
        return 0;
    } catch (const std::exception& e) {
        std::cerr<<"legacy oracle failed: "<<e.what()<<'\n';
        return 1;
    }
}
