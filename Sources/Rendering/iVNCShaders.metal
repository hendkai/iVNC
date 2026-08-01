#include <metal_stdlib>
using namespace metal;

struct RasterData {
    float4 position [[position]];
    float2 textureCoordinate;
};

vertex RasterData ivncVertex(uint vertexID [[vertex_id]]) {
    constexpr float2 positions[] = {
        {-1.0, -1.0}, { 1.0, -1.0}, {-1.0,  1.0}, { 1.0,  1.0}
    };
    constexpr float2 textureCoordinates[] = {
        {0.0, 1.0}, {1.0, 1.0}, {0.0, 0.0}, {1.0, 0.0}
    };
    RasterData out;
    out.position = float4(positions[vertexID], 0.0, 1.0);
    out.textureCoordinate = textureCoordinates[vertexID];
    return out;
}

fragment float4 ivncFragment(RasterData in [[stage_in]],
                            texture2d<float> framebuffer [[texture(0)]],
                            sampler nearestSampler [[sampler(0)]]) {
    return framebuffer.sample(nearestSampler, in.textureCoordinate);
}
