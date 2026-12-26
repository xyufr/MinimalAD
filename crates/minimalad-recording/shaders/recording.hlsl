// Shaders of the screen recorder. build.rs compiles them.

#define MAX_RINGS 18

cbuffer Parameters : register(b0)
{
    // Center, radius and enlargement of the lens.
    float4 lens;
    // Position and size of the mouse pointer.
    float4 pointer;
    // Number of rings, then 1 if there is a lens and 1 if there is a pointer.
    uint4 counts;
    // Size of the picture, and of the video.
    float4 size;
    // For `turn`: source = origin + x * across + y * down.
    float4 origin;
    float4 steps;
    // Center, inner and outer radius of each ring, then its color and opacity.
    float4 shapes[MAX_RINGS];
    float4 paints[MAX_RINGS];
};

Texture2D<float4> picture : register(t0);
// The pointer drawn on black, and below it the pointer drawn on white.
Texture2D<float4> pointerPicture : register(t1);
SamplerState smooth : register(s0);

float4 fullscreen(uint id : SV_VertexID) : SV_Position
{
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

// Everything that is drawn over the screen: the lens, the rings and the pointer, in this order.
float4 overlay(float4 position : SV_Position) : SV_Target
{
    float2 p = floor(position.xy);
    float3 color = picture.Load(int3(p, 0)).rgb;
    if (counts.y != 0)
    {
        float2 d = p - lens.xy;
        if (dot(d, d) <= lens.z * lens.z)
        {
            color = picture.SampleLevel(smooth, (lens.xy + d / lens.w + 0.5) / size.xy, 0).rgb;
        }
    }
    for (uint i = 0; i < counts.x; i++)
    {
        float distance = length(p - shapes[i].xy);
        float cover = saturate(shapes[i].w - distance + 0.5);
        if (shapes[i].z > 0)
        {
            cover *= saturate(distance - shapes[i].z + 0.5);
        }
        color = lerp(color, paints[i].rgb, cover * paints[i].a);
    }
    if (counts.z != 0)
    {
        float2 q = p - pointer.xy;
        if (all(q >= 0) && all(q < pointer.zw))
        {
            // The difference tells how much of the background is visible; it is negative where the pointer inverts it.
            float3 black = pointerPicture.Load(int3(q, 0)).rgb;
            float3 white = pointerPicture.Load(int3(q.x, q.y + pointer.w, 0)).rgb;
            color = saturate(black + color * (white - black));
        }
    }
    return float4(color, 1);
}

// Copies a monitor that is used upright or upside down; its picture arrives unrotated.
float4 turn(float4 position : SV_Position) : SV_Target
{
    float2 p = floor(position.xy);
    return float4(picture.Load(int3(origin.xy + p.x * steps.xy + p.y * steps.zw, 0)).rgb, 1);
}

// BT.709 with the limited range of video, for the encoder that works without the graphics card.
float luma(float4 position : SV_Position) : SV_Target
{
    float3 c = picture.SampleLevel(smooth, position.xy / size.zw, 0).rgb;
    return (16 + 219 * dot(c, float3(0.2126, 0.7152, 0.0722))) / 255;
}

float2 chroma(float4 position : SV_Position) : SV_Target
{
    // Color samples lie on the even columns and between two rows.
    float2 p = floor(position.xy) * 2 + float2(0.5, 1);
    float3 c = 0.5 * (picture.SampleLevel(smooth, (p - float2(0.5, 0)) / size.zw, 0).rgb
        + picture.SampleLevel(smooth, (p + float2(0.5, 0)) / size.zw, 0).rgb);
    float y = dot(c, float3(0.2126, 0.7152, 0.0722));
    return (128 + 224 * float2((c.b - y) / 1.8556, (c.r - y) / 1.5748)) / 255;
}
