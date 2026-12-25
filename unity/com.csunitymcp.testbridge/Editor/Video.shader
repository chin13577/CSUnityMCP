// Turns a picture into what video encoders take (NV12, colours as in BT.709): the
// brightness of every pixel, and below that one colour for every four pixels. So the
// processor has less than half to copy, and nothing to convert.
Shader "Hidden/csunitymcp/Video"
{
    Properties { _MainTex ("", 2D) = "" {} }
    SubShader
    {
        Cull Off ZWrite Off ZTest Always
        Pass
        {
            CGPROGRAM
            #pragma target 4.5
            #pragma vertex vert_img
            #pragma fragment frag
            // Otherwise the first pictures would show that the shader is still being compiled.
            #pragma editor_sync_compilation
            #include "UnityCG.cginc"

            Texture2D _MainTex;
            int _Width, _Height;

            float3 At(int x, int y)
            {
                float3 c = _MainTex.Load(int3(x, y, 0)).rgb;
                #ifndef UNITY_COLORSPACE_GAMMA
                c = float3(LinearToGammaSpaceExact(c.r), LinearToGammaSpaceExact(c.g), LinearToGammaSpaceExact(c.b));
                #endif
                return c;
            }

            float frag(v2f_img i, float4 at : SV_Position) : SV_Target
            {
                int x = at.x, y = at.y;
                const float3 bright = float3(0.2126, 0.7152, 0.0722);
                if (y < _Height)
                    return (16 + 219 * dot(At(x, y), bright)) / 255;
                int left = x / 2 * 2, top = (y - _Height) * 2;
                float3 c = (At(left, top) + At(left + 1, top) + At(left, top + 1) + At(left + 1, top + 1)) / 4;
                float l = dot(c, bright);
                return (128 + 224 * (x == left ? (c.b - l) / 1.8556 : (c.r - l) / 1.5748)) / 255;
            }
            ENDCG
        }
    }
}
