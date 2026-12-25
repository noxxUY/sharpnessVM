// Generated from virglrenderer's virgl_hw.h (format numbers) and u_format.yaml (layouts), MIT licence.
use super::{Colorspace::*, Desc, Kind::*, Layout::*, NC, c, f};

#[allow(dead_code)]
pub mod fmt {
    pub const NONE: u32 = 0;
    pub const B8G8R8A8_UNORM: u32 = 1;
    pub const B8G8R8X8_UNORM: u32 = 2;
    pub const A8R8G8B8_UNORM: u32 = 3;
    pub const X8R8G8B8_UNORM: u32 = 4;
    pub const B5G5R5A1_UNORM: u32 = 5;
    pub const B4G4R4A4_UNORM: u32 = 6;
    pub const B5G6R5_UNORM: u32 = 7;
    pub const R10G10B10A2_UNORM: u32 = 8;
    pub const L8_UNORM: u32 = 9;
    pub const A8_UNORM: u32 = 10;
    pub const I8_UNORM: u32 = 11;
    pub const L8A8_UNORM: u32 = 12;
    pub const L16_UNORM: u32 = 13;
    pub const U8Y8V8Y8_422_UNORM: u32 = 14;
    pub const Y8U8Y8V8_422_UNORM: u32 = 15;
    pub const Z16_UNORM: u32 = 16;
    pub const Z32_UNORM: u32 = 17;
    pub const Z32_FLOAT: u32 = 18;
    pub const Z24_UNORM_S8_UINT: u32 = 19;
    pub const S8_UINT_Z24_UNORM: u32 = 20;
    pub const Z24X8_UNORM: u32 = 21;
    pub const X8Z24_UNORM: u32 = 22;
    pub const S8_UINT: u32 = 23;
    pub const R64_FLOAT: u32 = 24;
    pub const R64G64_FLOAT: u32 = 25;
    pub const R64G64B64_FLOAT: u32 = 26;
    pub const R64G64B64A64_FLOAT: u32 = 27;
    pub const R32_FLOAT: u32 = 28;
    pub const R32G32_FLOAT: u32 = 29;
    pub const R32G32B32_FLOAT: u32 = 30;
    pub const R32G32B32A32_FLOAT: u32 = 31;
    pub const R32_UNORM: u32 = 32;
    pub const R32G32_UNORM: u32 = 33;
    pub const R32G32B32_UNORM: u32 = 34;
    pub const R32G32B32A32_UNORM: u32 = 35;
    pub const R32_USCALED: u32 = 36;
    pub const R32G32_USCALED: u32 = 37;
    pub const R32G32B32_USCALED: u32 = 38;
    pub const R32G32B32A32_USCALED: u32 = 39;
    pub const R32_SNORM: u32 = 40;
    pub const R32G32_SNORM: u32 = 41;
    pub const R32G32B32_SNORM: u32 = 42;
    pub const R32G32B32A32_SNORM: u32 = 43;
    pub const R32_SSCALED: u32 = 44;
    pub const R32G32_SSCALED: u32 = 45;
    pub const R32G32B32_SSCALED: u32 = 46;
    pub const R32G32B32A32_SSCALED: u32 = 47;
    pub const R16_UNORM: u32 = 48;
    pub const R16G16_UNORM: u32 = 49;
    pub const R16G16B16_UNORM: u32 = 50;
    pub const R16G16B16A16_UNORM: u32 = 51;
    pub const R16_USCALED: u32 = 52;
    pub const R16G16_USCALED: u32 = 53;
    pub const R16G16B16_USCALED: u32 = 54;
    pub const R16G16B16A16_USCALED: u32 = 55;
    pub const R16_SNORM: u32 = 56;
    pub const R16G16_SNORM: u32 = 57;
    pub const R16G16B16_SNORM: u32 = 58;
    pub const R16G16B16A16_SNORM: u32 = 59;
    pub const R16_SSCALED: u32 = 60;
    pub const R16G16_SSCALED: u32 = 61;
    pub const R16G16B16_SSCALED: u32 = 62;
    pub const R16G16B16A16_SSCALED: u32 = 63;
    pub const R8_UNORM: u32 = 64;
    pub const R8G8_UNORM: u32 = 65;
    pub const R8G8B8_UNORM: u32 = 66;
    pub const R8G8B8A8_UNORM: u32 = 67;
    pub const X8B8G8R8_UNORM: u32 = 68;
    pub const R8_USCALED: u32 = 69;
    pub const R8G8_USCALED: u32 = 70;
    pub const R8G8B8_USCALED: u32 = 71;
    pub const R8G8B8A8_USCALED: u32 = 72;
    pub const R8_SNORM: u32 = 74;
    pub const R8G8_SNORM: u32 = 75;
    pub const R8G8B8_SNORM: u32 = 76;
    pub const R8G8B8A8_SNORM: u32 = 77;
    pub const R8_SSCALED: u32 = 82;
    pub const R8G8_SSCALED: u32 = 83;
    pub const R8G8B8_SSCALED: u32 = 84;
    pub const R8G8B8A8_SSCALED: u32 = 85;
    pub const R32_FIXED: u32 = 87;
    pub const R32G32_FIXED: u32 = 88;
    pub const R32G32B32_FIXED: u32 = 89;
    pub const R32G32B32A32_FIXED: u32 = 90;
    pub const R16_FLOAT: u32 = 91;
    pub const R16G16_FLOAT: u32 = 92;
    pub const R16G16B16_FLOAT: u32 = 93;
    pub const R16G16B16A16_FLOAT: u32 = 94;
    pub const L8_SRGB: u32 = 95;
    pub const L8A8_SRGB: u32 = 96;
    pub const R8G8B8_SRGB: u32 = 97;
    pub const A8B8G8R8_SRGB: u32 = 98;
    pub const X8B8G8R8_SRGB: u32 = 99;
    pub const B8G8R8A8_SRGB: u32 = 100;
    pub const B8G8R8X8_SRGB: u32 = 101;
    pub const A8R8G8B8_SRGB: u32 = 102;
    pub const X8R8G8B8_SRGB: u32 = 103;
    pub const R8G8B8A8_SRGB: u32 = 104;
    pub const DXT1_RGB: u32 = 105;
    pub const DXT1_RGBA: u32 = 106;
    pub const DXT3_RGBA: u32 = 107;
    pub const DXT5_RGBA: u32 = 108;
    pub const DXT1_SRGB: u32 = 109;
    pub const DXT1_SRGBA: u32 = 110;
    pub const DXT3_SRGBA: u32 = 111;
    pub const DXT5_SRGBA: u32 = 112;
    pub const RGTC1_UNORM: u32 = 113;
    pub const RGTC1_SNORM: u32 = 114;
    pub const RGTC2_UNORM: u32 = 115;
    pub const RGTC2_SNORM: u32 = 116;
    pub const R8G8_B8G8_422_UNORM: u32 = 117;
    pub const G8R8_G8B8_422_UNORM: u32 = 118;
    pub const R8SG8SB8UX8U_NORM: u32 = 119;
    pub const R5SG5SB6U_NORM: u32 = 120;
    pub const A8B8G8R8_UNORM: u32 = 121;
    pub const B5G5R5X1_UNORM: u32 = 122;
    pub const R10G10B10A2_USCALED: u32 = 123;
    pub const R11G11B10_FLOAT: u32 = 124;
    pub const R9G9B9E5_FLOAT: u32 = 125;
    pub const Z32_FLOAT_S8X24_UINT: u32 = 126;
    pub const R1_UNORM: u32 = 127;
    pub const R10G10B10X2_USCALED: u32 = 128;
    pub const R10G10B10X2_SNORM: u32 = 129;
    pub const L4A4_UNORM: u32 = 130;
    pub const B10G10R10A2_UNORM: u32 = 131;
    pub const R10SG10SB10SA2U_NORM: u32 = 132;
    pub const R8G8BX_SNORM: u32 = 133;
    pub const R8G8B8X8_UNORM: u32 = 134;
    pub const B4G4R4X4_UNORM: u32 = 135;
    pub const X24S8_UINT: u32 = 136;
    pub const S8X24_UINT: u32 = 137;
    pub const X32_S8X24_UINT: u32 = 138;
    pub const B2G3R3_UNORM: u32 = 139;
    pub const L16A16_UNORM: u32 = 140;
    pub const A16_UNORM: u32 = 141;
    pub const I16_UNORM: u32 = 142;
    pub const LATC1_UNORM: u32 = 143;
    pub const LATC1_SNORM: u32 = 144;
    pub const LATC2_UNORM: u32 = 145;
    pub const LATC2_SNORM: u32 = 146;
    pub const A8_SNORM: u32 = 147;
    pub const L8_SNORM: u32 = 148;
    pub const L8A8_SNORM: u32 = 149;
    pub const I8_SNORM: u32 = 150;
    pub const A16_SNORM: u32 = 151;
    pub const L16_SNORM: u32 = 152;
    pub const L16A16_SNORM: u32 = 153;
    pub const I16_SNORM: u32 = 154;
    pub const A16_FLOAT: u32 = 155;
    pub const L16_FLOAT: u32 = 156;
    pub const L16A16_FLOAT: u32 = 157;
    pub const I16_FLOAT: u32 = 158;
    pub const A32_FLOAT: u32 = 159;
    pub const L32_FLOAT: u32 = 160;
    pub const L32A32_FLOAT: u32 = 161;
    pub const I32_FLOAT: u32 = 162;
    pub const Y8_V8_U8_420_UNORM: u32 = 163;
    pub const Y8_V8_U8_422_UNORM: u32 = 164;
    pub const Y8_U8_V8_420_UNORM: u32 = 165;
    pub const Y8_U8V8_420_UNORM: u32 = 166;
    pub const Y8_V8U8_420_UNORM: u32 = 167;
    pub const A4R4_UNORM: u32 = 168;
    pub const R4A4_UNORM: u32 = 169;
    pub const R8A8_UNORM: u32 = 170;
    pub const A8R8_UNORM: u32 = 171;
    pub const R10G10B10A2_SSCALED: u32 = 172;
    pub const R10G10B10A2_SNORM: u32 = 173;
    pub const B10G10R10A2_USCALED: u32 = 174;
    pub const B10G10R10A2_SSCALED: u32 = 175;
    pub const B10G10R10A2_SNORM: u32 = 176;
    pub const R8_UINT: u32 = 177;
    pub const R8G8_UINT: u32 = 178;
    pub const R8G8B8_UINT: u32 = 179;
    pub const R8G8B8A8_UINT: u32 = 180;
    pub const R8_SINT: u32 = 181;
    pub const R8G8_SINT: u32 = 182;
    pub const R8G8B8_SINT: u32 = 183;
    pub const R8G8B8A8_SINT: u32 = 184;
    pub const R16_UINT: u32 = 185;
    pub const R16G16_UINT: u32 = 186;
    pub const R16G16B16_UINT: u32 = 187;
    pub const R16G16B16A16_UINT: u32 = 188;
    pub const R16_SINT: u32 = 189;
    pub const R16G16_SINT: u32 = 190;
    pub const R16G16B16_SINT: u32 = 191;
    pub const R16G16B16A16_SINT: u32 = 192;
    pub const R32_UINT: u32 = 193;
    pub const R32G32_UINT: u32 = 194;
    pub const R32G32B32_UINT: u32 = 195;
    pub const R32G32B32A32_UINT: u32 = 196;
    pub const R32_SINT: u32 = 197;
    pub const R32G32_SINT: u32 = 198;
    pub const R32G32B32_SINT: u32 = 199;
    pub const R32G32B32A32_SINT: u32 = 200;
    pub const A8_UINT: u32 = 201;
    pub const I8_UINT: u32 = 202;
    pub const L8_UINT: u32 = 203;
    pub const L8A8_UINT: u32 = 204;
    pub const A8_SINT: u32 = 205;
    pub const I8_SINT: u32 = 206;
    pub const L8_SINT: u32 = 207;
    pub const L8A8_SINT: u32 = 208;
    pub const A16_UINT: u32 = 209;
    pub const I16_UINT: u32 = 210;
    pub const L16_UINT: u32 = 211;
    pub const L16A16_UINT: u32 = 212;
    pub const A16_SINT: u32 = 213;
    pub const I16_SINT: u32 = 214;
    pub const L16_SINT: u32 = 215;
    pub const L16A16_SINT: u32 = 216;
    pub const A32_UINT: u32 = 217;
    pub const I32_UINT: u32 = 218;
    pub const L32_UINT: u32 = 219;
    pub const L32A32_UINT: u32 = 220;
    pub const A32_SINT: u32 = 221;
    pub const I32_SINT: u32 = 222;
    pub const L32_SINT: u32 = 223;
    pub const L32A32_SINT: u32 = 224;
    pub const B10G10R10A2_UINT: u32 = 225;
    pub const ETC1_RGB8: u32 = 226;
    pub const R8G8_R8B8_422_UNORM: u32 = 227;
    pub const G8R8_B8R8_422_UNORM: u32 = 228;
    pub const R8G8B8X8_SNORM: u32 = 229;
    pub const R8G8B8X8_SRGB: u32 = 230;
    pub const R8G8B8X8_UINT: u32 = 231;
    pub const R8G8B8X8_SINT: u32 = 232;
    pub const B10G10R10X2_UNORM: u32 = 233;
    pub const R16G16B16X16_UNORM: u32 = 234;
    pub const R16G16B16X16_SNORM: u32 = 235;
    pub const R16G16B16X16_FLOAT: u32 = 236;
    pub const R16G16B16X16_UINT: u32 = 237;
    pub const R16G16B16X16_SINT: u32 = 238;
    pub const R32G32B32X32_FLOAT: u32 = 239;
    pub const R32G32B32X32_UINT: u32 = 240;
    pub const R32G32B32X32_SINT: u32 = 241;
    pub const R8A8_SNORM: u32 = 242;
    pub const R16A16_UNORM: u32 = 243;
    pub const R16A16_SNORM: u32 = 244;
    pub const R16A16_FLOAT: u32 = 245;
    pub const R32A32_FLOAT: u32 = 246;
    pub const R8A8_UINT: u32 = 247;
    pub const R8A8_SINT: u32 = 248;
    pub const R16A16_UINT: u32 = 249;
    pub const R16A16_SINT: u32 = 250;
    pub const R32A32_UINT: u32 = 251;
    pub const R32A32_SINT: u32 = 252;
    pub const R10G10B10A2_UINT: u32 = 253;
    pub const B5G6R5_SRGB: u32 = 254;
    pub const BPTC_RGBA_UNORM: u32 = 255;
    pub const BPTC_SRGBA: u32 = 256;
    pub const BPTC_RGB_FLOAT: u32 = 257;
    pub const BPTC_RGB_UFLOAT: u32 = 258;
    pub const G8R8_UNORM: u32 = 263;
    pub const G8R8_SNORM: u32 = 264;
    pub const G16R16_UNORM: u32 = 265;
    pub const G16R16_SNORM: u32 = 266;
    pub const A8B8G8R8_SNORM: u32 = 267;
    pub const X8B8G8R8_SNORM: u32 = 268;
    pub const ETC2_RGB8: u32 = 269;
    pub const ETC2_SRGB8: u32 = 270;
    pub const ETC2_RGB8A1: u32 = 271;
    pub const ETC2_SRGB8A1: u32 = 272;
    pub const ETC2_RGBA8: u32 = 273;
    pub const ETC2_SRGBA8: u32 = 274;
    pub const ETC2_R11_UNORM: u32 = 275;
    pub const ETC2_R11_SNORM: u32 = 276;
    pub const ETC2_RG11_UNORM: u32 = 277;
    pub const ETC2_RG11_SNORM: u32 = 278;
    pub const ASTC_4X4: u32 = 279;
    pub const ASTC_5X4: u32 = 280;
    pub const ASTC_5X5: u32 = 281;
    pub const ASTC_6X5: u32 = 282;
    pub const ASTC_6X6: u32 = 283;
    pub const ASTC_8X5: u32 = 284;
    pub const ASTC_8X6: u32 = 285;
    pub const ASTC_8X8: u32 = 286;
    pub const ASTC_10X5: u32 = 287;
    pub const ASTC_10X6: u32 = 288;
    pub const ASTC_10X8: u32 = 289;
    pub const ASTC_10X10: u32 = 290;
    pub const ASTC_12X10: u32 = 291;
    pub const ASTC_12X12: u32 = 292;
    pub const ASTC_4X4_SRGB: u32 = 293;
    pub const ASTC_5X4_SRGB: u32 = 294;
    pub const ASTC_5X5_SRGB: u32 = 295;
    pub const ASTC_6X5_SRGB: u32 = 296;
    pub const ASTC_6X6_SRGB: u32 = 297;
    pub const ASTC_8X5_SRGB: u32 = 298;
    pub const ASTC_8X6_SRGB: u32 = 299;
    pub const ASTC_8X8_SRGB: u32 = 300;
    pub const ASTC_10X5_SRGB: u32 = 301;
    pub const ASTC_10X6_SRGB: u32 = 302;
    pub const ASTC_10X8_SRGB: u32 = 303;
    pub const ASTC_10X10_SRGB: u32 = 304;
    pub const ASTC_12X10_SRGB: u32 = 305;
    pub const ASTC_12X12_SRGB: u32 = 306;
    pub const R10G10B10X2_UNORM: u32 = 308;
    pub const A4B4G4R4_UNORM: u32 = 311;
    pub const R8_SRGB: u32 = 312;
    pub const R8G8_SRGB: u32 = 313;
    pub const X6Y10_X6U10X6V10_420_UNORM: u32 = 314;
    pub const X4Y12_X4U12X4V12_420_UNORM: u32 = 315;
    pub const Y16_U16V16_420_UNORM: u32 = 316;
    pub const B8G8R8_UNORM: u32 = 317;
    pub const R3G3B2_UNORM: u32 = 318;
    pub const R4G4B4A4_UNORM: u32 = 319;
    pub const R5G5B5A1_UNORM: u32 = 320;
    pub const R5G6B5_UNORM: u32 = 321;
    pub const Y8_400_UNORM: u32 = 322;
    pub const Y8_U8_V8_444_UNORM: u32 = 323;
    pub const Y8_U8_V8_422_UNORM: u32 = 324;
    pub const Y8_U8V8_422_UNORM: u32 = 325;
    pub const Y8_UNORM: u32 = 326;
    pub const Y8V8Y8U8_422_UNORM: u32 = 327;
    pub const Z16_UNORM_S8_UINT: u32 = 328;
    pub const Z24_UNORM_S8_UINT_AS_R8G8B8A8: u32 = 329;
    pub const A1B5G5R5_UINT: u32 = 330;
    pub const A1B5G5R5_UNORM: u32 = 331;
    pub const A1R5G5B5_UINT: u32 = 332;
    pub const A1R5G5B5_UNORM: u32 = 333;
    pub const A2B10G10R10_UINT: u32 = 334;
    pub const A2B10G10R10_UNORM: u32 = 335;
    pub const A2R10G10B10_UINT: u32 = 336;
    pub const A2R10G10B10_UNORM: u32 = 337;
    pub const A4B4G4R4_UINT: u32 = 338;
    pub const A4R4G4B4_UINT: u32 = 339;
    pub const A4R4G4B4_UNORM: u32 = 340;
    pub const A8B8G8R8_SINT: u32 = 341;
    pub const A8B8G8R8_SSCALED: u32 = 342;
    pub const A8B8G8R8_UINT: u32 = 343;
    pub const A8B8G8R8_USCALED: u32 = 344;
    pub const A8R8G8B8_SINT: u32 = 345;
    pub const A8R8G8B8_SNORM: u32 = 346;
    pub const A8R8G8B8_UINT: u32 = 347;
    pub const ASTC_3X3X3: u32 = 348;
    pub const ASTC_3X3X3_SRGB: u32 = 349;
    pub const ASTC_4X3X3: u32 = 350;
    pub const ASTC_4X3X3_SRGB: u32 = 351;
    pub const ASTC_4X4X3: u32 = 352;
    pub const ASTC_4X4X3_SRGB: u32 = 353;
    pub const ASTC_4X4X4: u32 = 354;
    pub const ASTC_4X4X4_SRGB: u32 = 355;
    pub const ASTC_5X4X4: u32 = 356;
    pub const ASTC_5X4X4_SRGB: u32 = 357;
    pub const ASTC_5X5X4: u32 = 358;
    pub const ASTC_5X5X4_SRGB: u32 = 359;
    pub const ASTC_5X5X5: u32 = 360;
    pub const ASTC_5X5X5_SRGB: u32 = 361;
    pub const ASTC_6X5X5: u32 = 362;
    pub const ASTC_6X5X5_SRGB: u32 = 363;
    pub const ASTC_6X6X5: u32 = 364;
    pub const ASTC_6X6X5_SRGB: u32 = 365;
    pub const ASTC_6X6X6: u32 = 366;
    pub const ASTC_6X6X6_SRGB: u32 = 367;
    pub const ATC_RGB: u32 = 368;
    pub const ATC_RGBA_EXPLICIT: u32 = 369;
    pub const ATC_RGBA_INTERPOLATED: u32 = 370;
    pub const A8Y8U8V8_444_UNORM: u32 = 371;
    pub const B10G10R10A2_SINT: u32 = 372;
    pub const B10G10R10X2_SINT: u32 = 373;
    pub const B10G10R10X2_SNORM: u32 = 374;
    pub const B2G3R3_UINT: u32 = 375;
    pub const B4G4R4A4_UINT: u32 = 376;
    pub const B5G5R5A1_UINT: u32 = 377;
    pub const B5G6R5_UINT: u32 = 378;
    pub const B8G8R8A8_SINT: u32 = 379;
    pub const B8G8R8A8_SNORM: u32 = 380;
    pub const B8G8R8A8_SSCALED: u32 = 381;
    pub const B8G8R8A8_UINT: u32 = 382;
    pub const B8G8R8A8_USCALED: u32 = 383;
    pub const B8G8_R8G8_422_UNORM: u32 = 384;
    pub const B8G8R8_SINT: u32 = 385;
    pub const B8G8R8_SNORM: u32 = 386;
    pub const B8G8R8_SRGB: u32 = 387;
    pub const B8G8R8_SSCALED: u32 = 388;
    pub const B8G8R8_UINT: u32 = 389;
    pub const B8G8R8_USCALED: u32 = 390;
    pub const B8G8R8X8_SINT: u32 = 391;
    pub const B8G8R8X8_SNORM: u32 = 392;
    pub const B8G8R8X8_UINT: u32 = 393;
    pub const B8R8_G8R8_422_UNORM: u32 = 394;
    pub const FXT1_RGB: u32 = 395;
    pub const FXT1_RGBA: u32 = 396;
    pub const G16R16_SINT: u32 = 397;
    pub const G8B8_G8R8_422_UNORM: u32 = 398;
    pub const G8_B8_R8_420_UNORM: u32 = 399;
    pub const G8_B8R8_420_UNORM: u32 = 400;
    pub const G8R8_SINT: u32 = 401;
    pub const Y10Y10Y10X2_U10V10U10X2V10U10V10X2_420_UNORM: u32 = 402;
    pub const R10G10B10A2_SINT: u32 = 403;
    pub const R10G10B10X2_SINT: u32 = 404;
    pub const R3G3B2_UINT: u32 = 405;
    pub const R4G4B4A4_UINT: u32 = 406;
    pub const R4G4B4X4_UNORM: u32 = 407;
    pub const R5G5B5A1_UINT: u32 = 408;
    pub const R5G5B5X1_UNORM: u32 = 409;
    pub const R5G6B5_SRGB: u32 = 410;
    pub const R5G6B5_UINT: u32 = 411;
    pub const R64G64B64A64_SINT: u32 = 412;
    pub const R64G64B64A64_UINT: u32 = 413;
    pub const R64G64B64_SINT: u32 = 414;
    pub const R64G64B64_UINT: u32 = 415;
    pub const R64G64_SINT: u32 = 416;
    pub const R64G64_UINT: u32 = 417;
    pub const R64_SINT: u32 = 418;
    pub const R64_UINT: u32 = 419;
    pub const R8_B8_G8_420_UNORM: u32 = 420;
    pub const R8_B8G8_420_UNORM: u32 = 421;
    pub const R8B8_R8G8_422_UNORM: u32 = 422;
    pub const R8_G8_B8_420_UNORM: u32 = 423;
    pub const R8_G8B8_420_UNORM: u32 = 424;
    pub const R8_G8_B8_444_UNORM: u32 = 425;
    pub const V8Y8U8Y8_422_UNORM: u32 = 426;
    pub const X1B5G5R5_UNORM: u32 = 427;
    pub const X1R5G5B5_UNORM: u32 = 428;
    pub const X8Y8U8V8_444_UNORM: u32 = 429;
    pub const X8B8G8R8_SINT: u32 = 430;
    pub const X8R8G8B8_SINT: u32 = 431;
    pub const X8R8G8B8_SNORM: u32 = 432;
    pub const Y16_U16_V16_420_UNORM: u32 = 433;
    pub const Y16_U16_V16_422_UNORM: u32 = 434;
    pub const Y16_U16V16_422_UNORM: u32 = 435;
    pub const Y16_U16_V16_444_UNORM: u32 = 436;
    pub const X6Y10X6U10X6Y10X6V10_422_UNORM: u32 = 437;
    pub const X4Y12X4U12X4Y12X4V12_422_UNORM: u32 = 438;
    pub const Y16U16Y16V16_422_UNORM: u32 = 439;
    pub const U10Y10V10A2_444_UNORM: u32 = 440;
    pub const X4U12X4Y12X4V12X4A12_444_UNORM: u32 = 441;
    pub const U16Y16V16A16_444_UNORM: u32 = 442;
    pub const Y10_U10V10_420_UNORM: u32 = 443;
    pub const Y10_U10V10_422_UNORM: u32 = 444;
    pub const Y8_U8_V8_440_UNORM: u32 = 445;
    pub const R10_G10B10_420_UNORM: u32 = 446;
    pub const R10_G10B10_422_UNORM: u32 = 447;
    pub const X6G10_X6B10X6R10_420_UNORM: u32 = 448;
    pub const X4G12_X4B12X4R12_420_UNORM: u32 = 449;
    pub const X6R10_UNORM: u32 = 450;
    pub const X6R10X6G10_UNORM: u32 = 451;
    pub const X4R12_UNORM: u32 = 452;
    pub const X4R12X4G12_UNORM: u32 = 453;
    pub const R8_G8B8_422_UNORM: u32 = 454;
    pub const R8_B8G8_422_UNORM: u32 = 455;
    pub const G8_B8R8_422_UNORM: u32 = 456;
    pub const ASTC_4X4_FLOAT: u32 = 457;
    pub const ASTC_5X4_FLOAT: u32 = 458;
    pub const ASTC_5X5_FLOAT: u32 = 459;
    pub const ASTC_6X5_FLOAT: u32 = 460;
    pub const ASTC_6X6_FLOAT: u32 = 461;
    pub const ASTC_8X5_FLOAT: u32 = 462;
    pub const ASTC_8X6_FLOAT: u32 = 463;
    pub const ASTC_8X8_FLOAT: u32 = 464;
    pub const ASTC_10X5_FLOAT: u32 = 465;
    pub const ASTC_10X6_FLOAT: u32 = 466;
    pub const ASTC_10X8_FLOAT: u32 = 467;
    pub const ASTC_10X10_FLOAT: u32 = 468;
    pub const ASTC_12X10_FLOAT: u32 = 469;
    pub const ASTC_12X12_FLOAT: u32 = 470;
    pub const Y8U8V8_420_UNORM_PACKED: u32 = 471;
    pub const Y10U10V10_420_UNORM_PACKED: u32 = 472;
    pub const R8G8B8_420_UNORM_PACKED: u32 = 473;
    pub const R10G10B10_420_UNORM_PACKED: u32 = 474;
    pub const Y10X6_U10X6_V10X6_420_UNORM: u32 = 475;
    pub const Y10X6_U10X6_V10X6_422_UNORM: u32 = 476;
    pub const Y10X6_U10X6_V10X6_444_UNORM: u32 = 477;
    pub const Y12X4_U12X4_V12X4_420_UNORM: u32 = 478;
    pub const Y12X4_U12X4_V12X4_422_UNORM: u32 = 479;
    pub const Y12X4_U12X4_V12X4_444_UNORM: u32 = 480;
    pub const X6Y10_X6U10X6V10_422_UNORM: u32 = 481;
}

#[rustfmt::skip]
pub static DESCS: &[Desc] = &[
    f(0, "NONE", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(1, "B8G8R8A8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [2, 1, 0, 3], Rgb),
    f(2, "B8G8R8X8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Void, 8, false, false)], [2, 1, 0, 5], Rgb),
    f(3, "A8R8G8B8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 2, 3, 0], Rgb),
    f(4, "X8R8G8B8_UNORM", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 2, 3, 5], Rgb),
    f(5, "B5G5R5A1_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 1, true, false)], [2, 1, 0, 3], Rgb),
    f(6, "B4G4R4A4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false)], [2, 1, 0, 3], Rgb),
    f(7, "B5G6R5_UNORM", 1, 1, 2, Plain, 3, [c(Unsigned, 5, true, false), c(Unsigned, 6, true, false), c(Unsigned, 5, true, false), NC], [2, 1, 0, 5], Rgb),
    f(8, "R10G10B10A2_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 2, true, false)], [0, 1, 2, 3], Rgb),
    f(9, "L8_UNORM", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(10, "A8_UNORM", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(11, "I8_UNORM", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(12, "L8A8_UNORM", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(13, "L16_UNORM", 1, 1, 2, Plain, 1, [c(Unsigned, 16, true, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(14, "U8Y8V8Y8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Yuv),
    f(15, "Y8U8Y8V8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Yuv),
    f(16, "Z16_UNORM", 1, 1, 2, Plain, 1, [c(Unsigned, 16, true, false), NC, NC, NC], [0, 6, 6, 6], Zs),
    f(17, "Z32_UNORM", 1, 1, 4, Plain, 1, [c(Unsigned, 32, true, false), NC, NC, NC], [0, 6, 6, 6], Zs),
    f(18, "Z32_FLOAT", 1, 1, 4, Plain, 1, [c(Float, 32, false, false), NC, NC, NC], [0, 6, 6, 6], Zs),
    f(19, "Z24_UNORM_S8_UINT", 1, 1, 4, Plain, 2, [c(Unsigned, 24, true, false), c(Unsigned, 8, false, true), NC, NC], [0, 1, 6, 6], Zs),
    f(20, "S8_UINT_Z24_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 8, false, true), c(Unsigned, 24, true, false), NC, NC], [1, 0, 6, 6], Zs),
    f(21, "Z24X8_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 24, true, false), c(Void, 8, false, false), NC, NC], [0, 6, 6, 6], Zs),
    f(22, "X8Z24_UNORM", 1, 1, 4, Plain, 2, [c(Void, 8, false, false), c(Unsigned, 24, true, false), NC, NC], [1, 6, 6, 6], Zs),
    f(23, "S8_UINT", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, true), NC, NC, NC], [6, 0, 6, 6], Zs),
    f(24, "R64_FLOAT", 1, 1, 8, Plain, 1, [c(Float, 64, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(25, "R64G64_FLOAT", 1, 1, 16, Plain, 2, [c(Float, 64, false, false), c(Float, 64, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(26, "R64G64B64_FLOAT", 1, 1, 24, Plain, 3, [c(Float, 64, false, false), c(Float, 64, false, false), c(Float, 64, false, false), NC], [0, 1, 2, 5], Rgb),
    f(27, "R64G64B64A64_FLOAT", 1, 1, 32, Plain, 4, [c(Float, 64, false, false), c(Float, 64, false, false), c(Float, 64, false, false), c(Float, 64, false, false)], [0, 1, 2, 3], Rgb),
    f(28, "R32_FLOAT", 1, 1, 4, Plain, 1, [c(Float, 32, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(29, "R32G32_FLOAT", 1, 1, 8, Plain, 2, [c(Float, 32, false, false), c(Float, 32, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(30, "R32G32B32_FLOAT", 1, 1, 12, Plain, 3, [c(Float, 32, false, false), c(Float, 32, false, false), c(Float, 32, false, false), NC], [0, 1, 2, 5], Rgb),
    f(31, "R32G32B32A32_FLOAT", 1, 1, 16, Plain, 4, [c(Float, 32, false, false), c(Float, 32, false, false), c(Float, 32, false, false), c(Float, 32, false, false)], [0, 1, 2, 3], Rgb),
    f(32, "R32_UNORM", 1, 1, 4, Plain, 1, [c(Unsigned, 32, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(33, "R32G32_UNORM", 1, 1, 8, Plain, 2, [c(Unsigned, 32, true, false), c(Unsigned, 32, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(34, "R32G32B32_UNORM", 1, 1, 12, Plain, 3, [c(Unsigned, 32, true, false), c(Unsigned, 32, true, false), c(Unsigned, 32, true, false), NC], [0, 1, 2, 5], Rgb),
    f(35, "R32G32B32A32_UNORM", 1, 1, 16, Plain, 4, [c(Unsigned, 32, true, false), c(Unsigned, 32, true, false), c(Unsigned, 32, true, false), c(Unsigned, 32, true, false)], [0, 1, 2, 3], Rgb),
    f(36, "R32_USCALED", 1, 1, 4, Plain, 1, [c(Unsigned, 32, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(37, "R32G32_USCALED", 1, 1, 8, Plain, 2, [c(Unsigned, 32, false, false), c(Unsigned, 32, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(38, "R32G32B32_USCALED", 1, 1, 12, Plain, 3, [c(Unsigned, 32, false, false), c(Unsigned, 32, false, false), c(Unsigned, 32, false, false), NC], [0, 1, 2, 5], Rgb),
    f(39, "R32G32B32A32_USCALED", 1, 1, 16, Plain, 4, [c(Unsigned, 32, false, false), c(Unsigned, 32, false, false), c(Unsigned, 32, false, false), c(Unsigned, 32, false, false)], [0, 1, 2, 3], Rgb),
    f(40, "R32_SNORM", 1, 1, 4, Plain, 1, [c(Signed, 32, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(41, "R32G32_SNORM", 1, 1, 8, Plain, 2, [c(Signed, 32, true, false), c(Signed, 32, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(42, "R32G32B32_SNORM", 1, 1, 12, Plain, 3, [c(Signed, 32, true, false), c(Signed, 32, true, false), c(Signed, 32, true, false), NC], [0, 1, 2, 5], Rgb),
    f(43, "R32G32B32A32_SNORM", 1, 1, 16, Plain, 4, [c(Signed, 32, true, false), c(Signed, 32, true, false), c(Signed, 32, true, false), c(Signed, 32, true, false)], [0, 1, 2, 3], Rgb),
    f(44, "R32_SSCALED", 1, 1, 4, Plain, 1, [c(Signed, 32, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(45, "R32G32_SSCALED", 1, 1, 8, Plain, 2, [c(Signed, 32, false, false), c(Signed, 32, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(46, "R32G32B32_SSCALED", 1, 1, 12, Plain, 3, [c(Signed, 32, false, false), c(Signed, 32, false, false), c(Signed, 32, false, false), NC], [0, 1, 2, 5], Rgb),
    f(47, "R32G32B32A32_SSCALED", 1, 1, 16, Plain, 4, [c(Signed, 32, false, false), c(Signed, 32, false, false), c(Signed, 32, false, false), c(Signed, 32, false, false)], [0, 1, 2, 3], Rgb),
    f(48, "R16_UNORM", 1, 1, 2, Plain, 1, [c(Unsigned, 16, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(49, "R16G16_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(50, "R16G16B16_UNORM", 1, 1, 6, Plain, 3, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), NC], [0, 1, 2, 5], Rgb),
    f(51, "R16G16B16A16_UNORM", 1, 1, 8, Plain, 4, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false)], [0, 1, 2, 3], Rgb),
    f(52, "R16_USCALED", 1, 1, 2, Plain, 1, [c(Unsigned, 16, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(53, "R16G16_USCALED", 1, 1, 4, Plain, 2, [c(Unsigned, 16, false, false), c(Unsigned, 16, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(54, "R16G16B16_USCALED", 1, 1, 6, Plain, 3, [c(Unsigned, 16, false, false), c(Unsigned, 16, false, false), c(Unsigned, 16, false, false), NC], [0, 1, 2, 5], Rgb),
    f(55, "R16G16B16A16_USCALED", 1, 1, 8, Plain, 4, [c(Unsigned, 16, false, false), c(Unsigned, 16, false, false), c(Unsigned, 16, false, false), c(Unsigned, 16, false, false)], [0, 1, 2, 3], Rgb),
    f(56, "R16_SNORM", 1, 1, 2, Plain, 1, [c(Signed, 16, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(57, "R16G16_SNORM", 1, 1, 4, Plain, 2, [c(Signed, 16, true, false), c(Signed, 16, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(58, "R16G16B16_SNORM", 1, 1, 6, Plain, 3, [c(Signed, 16, true, false), c(Signed, 16, true, false), c(Signed, 16, true, false), NC], [0, 1, 2, 5], Rgb),
    f(59, "R16G16B16A16_SNORM", 1, 1, 8, Plain, 4, [c(Signed, 16, true, false), c(Signed, 16, true, false), c(Signed, 16, true, false), c(Signed, 16, true, false)], [0, 1, 2, 3], Rgb),
    f(60, "R16_SSCALED", 1, 1, 2, Plain, 1, [c(Signed, 16, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(61, "R16G16_SSCALED", 1, 1, 4, Plain, 2, [c(Signed, 16, false, false), c(Signed, 16, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(62, "R16G16B16_SSCALED", 1, 1, 6, Plain, 3, [c(Signed, 16, false, false), c(Signed, 16, false, false), c(Signed, 16, false, false), NC], [0, 1, 2, 5], Rgb),
    f(63, "R16G16B16A16_SSCALED", 1, 1, 8, Plain, 4, [c(Signed, 16, false, false), c(Signed, 16, false, false), c(Signed, 16, false, false), c(Signed, 16, false, false)], [0, 1, 2, 3], Rgb),
    f(64, "R8_UNORM", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(65, "R8G8_UNORM", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(66, "R8G8B8_UNORM", 1, 1, 3, Plain, 3, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC], [0, 1, 2, 5], Rgb),
    f(67, "R8G8B8A8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 3], Rgb),
    f(68, "X8B8G8R8_UNORM", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [3, 2, 1, 5], Rgb),
    f(69, "R8_USCALED", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(70, "R8G8_USCALED", 1, 1, 2, Plain, 2, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(71, "R8G8B8_USCALED", 1, 1, 3, Plain, 3, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), NC], [0, 1, 2, 5], Rgb),
    f(72, "R8G8B8A8_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false)], [0, 1, 2, 3], Rgb),
    f(74, "R8_SNORM", 1, 1, 1, Plain, 1, [c(Signed, 8, true, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(75, "R8G8_SNORM", 1, 1, 2, Plain, 2, [c(Signed, 8, true, false), c(Signed, 8, true, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(76, "R8G8B8_SNORM", 1, 1, 3, Plain, 3, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), NC], [0, 1, 2, 5], Rgb),
    f(77, "R8G8B8A8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [0, 1, 2, 3], Rgb),
    f(82, "R8_SSCALED", 1, 1, 1, Plain, 1, [c(Signed, 8, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(83, "R8G8_SSCALED", 1, 1, 2, Plain, 2, [c(Signed, 8, false, false), c(Signed, 8, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(84, "R8G8B8_SSCALED", 1, 1, 3, Plain, 3, [c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false), NC], [0, 1, 2, 5], Rgb),
    f(85, "R8G8B8A8_SSCALED", 1, 1, 4, Plain, 4, [c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false)], [0, 1, 2, 3], Rgb),
    f(87, "R32_FIXED", 1, 1, 4, Plain, 1, [c(Fixed, 32, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(88, "R32G32_FIXED", 1, 1, 8, Plain, 2, [c(Fixed, 32, false, false), c(Fixed, 32, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(89, "R32G32B32_FIXED", 1, 1, 12, Plain, 3, [c(Fixed, 32, false, false), c(Fixed, 32, false, false), c(Fixed, 32, false, false), NC], [0, 1, 2, 5], Rgb),
    f(90, "R32G32B32A32_FIXED", 1, 1, 16, Plain, 4, [c(Fixed, 32, false, false), c(Fixed, 32, false, false), c(Fixed, 32, false, false), c(Fixed, 32, false, false)], [0, 1, 2, 3], Rgb),
    f(91, "R16_FLOAT", 1, 1, 2, Plain, 1, [c(Float, 16, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(92, "R16G16_FLOAT", 1, 1, 4, Plain, 2, [c(Float, 16, false, false), c(Float, 16, false, false), NC, NC], [0, 1, 4, 5], Rgb),
    f(93, "R16G16B16_FLOAT", 1, 1, 6, Plain, 3, [c(Float, 16, false, false), c(Float, 16, false, false), c(Float, 16, false, false), NC], [0, 1, 2, 5], Rgb),
    f(94, "R16G16B16A16_FLOAT", 1, 1, 8, Plain, 4, [c(Float, 16, false, false), c(Float, 16, false, false), c(Float, 16, false, false), c(Float, 16, false, false)], [0, 1, 2, 3], Rgb),
    f(95, "L8_SRGB", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 0, 0, 5], Srgb),
    f(96, "L8A8_SRGB", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [0, 0, 0, 1], Srgb),
    f(97, "R8G8B8_SRGB", 1, 1, 3, Plain, 3, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC], [0, 1, 2, 5], Srgb),
    f(98, "A8B8G8R8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [3, 2, 1, 0], Srgb),
    f(99, "X8B8G8R8_SRGB", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [3, 2, 1, 5], Srgb),
    f(100, "B8G8R8A8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [2, 1, 0, 3], Srgb),
    f(101, "B8G8R8X8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Void, 8, false, false)], [2, 1, 0, 5], Srgb),
    f(102, "A8R8G8B8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 2, 3, 0], Srgb),
    f(103, "X8R8G8B8_SRGB", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 2, 3, 5], Srgb),
    f(104, "R8G8B8A8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 3], Srgb),
    f(105, "DXT1_RGB", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(106, "DXT1_RGBA", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(107, "DXT3_RGBA", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(108, "DXT5_RGBA", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(109, "DXT1_SRGB", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Srgb),
    f(110, "DXT1_SRGBA", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(111, "DXT3_SRGBA", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(112, "DXT5_SRGBA", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(113, "RGTC1_UNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(114, "RGTC1_SNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(115, "RGTC2_UNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 4, 5], Rgb),
    f(116, "RGTC2_SNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 4, 5], Rgb),
    f(117, "R8G8_B8G8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Rgb),
    f(118, "G8R8_G8B8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Rgb),
    f(119, "R8SG8SB8UX8U_NORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Unsigned, 8, true, false), c(Void, 8, false, false)], [0, 1, 2, 5], Rgb),
    f(120, "R5SG5SB6U_NORM", 1, 1, 2, Plain, 3, [c(Signed, 5, true, false), c(Signed, 5, true, false), c(Unsigned, 6, true, false), NC], [0, 1, 2, 5], Rgb),
    f(121, "A8B8G8R8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [3, 2, 1, 0], Rgb),
    f(122, "B5G5R5X1_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Void, 1, false, false)], [2, 1, 0, 5], Rgb),
    f(123, "R10G10B10A2_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Unsigned, 2, false, false)], [0, 1, 2, 3], Rgb),
    f(124, "R11G11B10_FLOAT", 1, 1, 4, Other, 3, [c(Float, 11, false, false), c(Float, 11, false, false), c(Float, 10, false, false), NC], [0, 1, 2, 5], Rgb),
    f(125, "R9G9B9E5_FLOAT", 1, 1, 4, Other, 4, [c(Float, 9, false, false), c(Float, 9, false, false), c(Float, 9, false, false), c(Void, 5, false, false)], [0, 1, 2, 5], Rgb),
    f(126, "Z32_FLOAT_S8X24_UINT", 1, 1, 8, Plain, 3, [c(Float, 32, false, false), c(Unsigned, 8, false, true), c(Void, 24, false, false), NC], [0, 1, 6, 6], Zs),
    f(127, "R1_UNORM", 8, 1, 1, Other, 1, [c(Void, 8, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(128, "R10G10B10X2_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Void, 2, false, false)], [0, 1, 2, 5], Rgb),
    f(129, "R10G10B10X2_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 10, true, false), c(Void, 2, false, false)], [0, 1, 2, 5], Rgb),
    f(130, "L4A4_UNORM", 1, 1, 1, Plain, 2, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(131, "B10G10R10A2_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 2, true, false)], [2, 1, 0, 3], Rgb),
    f(132, "R10SG10SB10SA2U_NORM", 1, 1, 4, Plain, 4, [c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 10, true, false), c(Unsigned, 2, true, false)], [0, 1, 2, 3], Rgb),
    f(133, "R8G8Bx_SNORM", 1, 1, 2, Other, 2, [c(Signed, 8, true, false), c(Signed, 8, true, false), NC, NC], [0, 1, 2, 5], Rgb),
    f(134, "R8G8B8X8_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Void, 8, false, false)], [0, 1, 2, 5], Rgb),
    f(135, "B4G4R4X4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Void, 4, false, false)], [2, 1, 0, 5], Rgb),
    f(136, "X24S8_UINT", 1, 1, 4, Plain, 2, [c(Void, 24, false, false), c(Unsigned, 8, false, true), NC, NC], [6, 1, 6, 6], Zs),
    f(137, "S8X24_UINT", 1, 1, 4, Plain, 2, [c(Unsigned, 8, false, true), c(Void, 24, false, false), NC, NC], [6, 0, 6, 6], Zs),
    f(138, "X32_S8X24_UINT", 1, 1, 8, Plain, 3, [c(Void, 32, false, false), c(Unsigned, 8, false, true), c(Void, 24, false, false), NC], [6, 1, 6, 6], Zs),
    f(139, "B2G3R3_UNORM", 1, 1, 1, Plain, 3, [c(Unsigned, 2, true, false), c(Unsigned, 3, true, false), c(Unsigned, 3, true, false), NC], [2, 1, 0, 5], Rgb),
    f(140, "L16A16_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(141, "A16_UNORM", 1, 1, 2, Plain, 1, [c(Unsigned, 16, true, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(142, "I16_UNORM", 1, 1, 2, Plain, 1, [c(Unsigned, 16, true, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(143, "LATC1_UNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(144, "LATC1_SNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(145, "LATC2_UNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 0, 0, 1], Rgb),
    f(146, "LATC2_SNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 0, 0, 1], Rgb),
    f(147, "A8_SNORM", 1, 1, 1, Plain, 1, [c(Signed, 8, true, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(148, "L8_SNORM", 1, 1, 1, Plain, 1, [c(Signed, 8, true, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(149, "L8A8_SNORM", 1, 1, 2, Plain, 2, [c(Signed, 8, true, false), c(Signed, 8, true, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(150, "I8_SNORM", 1, 1, 1, Plain, 1, [c(Signed, 8, true, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(151, "A16_SNORM", 1, 1, 2, Plain, 1, [c(Signed, 16, true, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(152, "L16_SNORM", 1, 1, 2, Plain, 1, [c(Signed, 16, true, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(153, "L16A16_SNORM", 1, 1, 4, Plain, 2, [c(Signed, 16, true, false), c(Signed, 16, true, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(154, "I16_SNORM", 1, 1, 2, Plain, 1, [c(Signed, 16, true, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(155, "A16_FLOAT", 1, 1, 2, Plain, 1, [c(Float, 16, false, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(156, "L16_FLOAT", 1, 1, 2, Plain, 1, [c(Float, 16, false, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(157, "L16A16_FLOAT", 1, 1, 4, Plain, 2, [c(Float, 16, false, false), c(Float, 16, false, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(158, "I16_FLOAT", 1, 1, 2, Plain, 1, [c(Float, 16, false, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(159, "A32_FLOAT", 1, 1, 4, Plain, 1, [c(Float, 32, false, false), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(160, "L32_FLOAT", 1, 1, 4, Plain, 1, [c(Float, 32, false, false), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(161, "L32A32_FLOAT", 1, 1, 8, Plain, 2, [c(Float, 32, false, false), c(Float, 32, false, false), NC, NC], [0, 0, 0, 1], Rgb),
    f(162, "I32_FLOAT", 1, 1, 4, Plain, 1, [c(Float, 32, false, false), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(163, "Y8_V8_U8_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(164, "Y8_V8_U8_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(165, "Y8_U8_V8_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(166, "Y8_U8V8_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(167, "Y8_V8U8_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(168, "A4R4_UNORM", 1, 1, 1, Plain, 2, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), NC, NC], [1, 4, 4, 0], Rgb),
    f(169, "R4A4_UNORM", 1, 1, 1, Plain, 2, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(170, "R8A8_UNORM", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(171, "A8R8_UNORM", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [1, 4, 4, 0], Rgb),
    f(172, "R10G10B10A2_SSCALED", 1, 1, 4, Plain, 4, [c(Signed, 10, false, false), c(Signed, 10, false, false), c(Signed, 10, false, false), c(Signed, 2, false, false)], [0, 1, 2, 3], Rgb),
    f(173, "R10G10B10A2_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 2, true, false)], [0, 1, 2, 3], Rgb),
    f(174, "B10G10R10A2_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Unsigned, 10, false, false), c(Unsigned, 2, false, false)], [2, 1, 0, 3], Rgb),
    f(175, "B10G10R10A2_SSCALED", 1, 1, 4, Plain, 4, [c(Signed, 10, false, false), c(Signed, 10, false, false), c(Signed, 10, false, false), c(Signed, 2, false, false)], [2, 1, 0, 3], Rgb),
    f(176, "B10G10R10A2_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 2, true, false)], [2, 1, 0, 3], Rgb),
    f(177, "R8_UINT", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(178, "R8G8_UINT", 1, 1, 2, Plain, 2, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(179, "R8G8B8_UINT", 1, 1, 3, Plain, 3, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), NC], [0, 1, 2, 5], Rgb),
    f(180, "R8G8B8A8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true)], [0, 1, 2, 3], Rgb),
    f(181, "R8_SINT", 1, 1, 1, Plain, 1, [c(Signed, 8, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(182, "R8G8_SINT", 1, 1, 2, Plain, 2, [c(Signed, 8, false, true), c(Signed, 8, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(183, "R8G8B8_SINT", 1, 1, 3, Plain, 3, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), NC], [0, 1, 2, 5], Rgb),
    f(184, "R8G8B8A8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [0, 1, 2, 3], Rgb),
    f(185, "R16_UINT", 1, 1, 2, Plain, 1, [c(Unsigned, 16, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(186, "R16G16_UINT", 1, 1, 4, Plain, 2, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(187, "R16G16B16_UINT", 1, 1, 6, Plain, 3, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), NC], [0, 1, 2, 5], Rgb),
    f(188, "R16G16B16A16_UINT", 1, 1, 8, Plain, 4, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), c(Unsigned, 16, false, true)], [0, 1, 2, 3], Rgb),
    f(189, "R16_SINT", 1, 1, 2, Plain, 1, [c(Signed, 16, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(190, "R16G16_SINT", 1, 1, 4, Plain, 2, [c(Signed, 16, false, true), c(Signed, 16, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(191, "R16G16B16_SINT", 1, 1, 6, Plain, 3, [c(Signed, 16, false, true), c(Signed, 16, false, true), c(Signed, 16, false, true), NC], [0, 1, 2, 5], Rgb),
    f(192, "R16G16B16A16_SINT", 1, 1, 8, Plain, 4, [c(Signed, 16, false, true), c(Signed, 16, false, true), c(Signed, 16, false, true), c(Signed, 16, false, true)], [0, 1, 2, 3], Rgb),
    f(193, "R32_UINT", 1, 1, 4, Plain, 1, [c(Unsigned, 32, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(194, "R32G32_UINT", 1, 1, 8, Plain, 2, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(195, "R32G32B32_UINT", 1, 1, 12, Plain, 3, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), NC], [0, 1, 2, 5], Rgb),
    f(196, "R32G32B32A32_UINT", 1, 1, 16, Plain, 4, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), c(Unsigned, 32, false, true)], [0, 1, 2, 3], Rgb),
    f(197, "R32_SINT", 1, 1, 4, Plain, 1, [c(Signed, 32, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(198, "R32G32_SINT", 1, 1, 8, Plain, 2, [c(Signed, 32, false, true), c(Signed, 32, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(199, "R32G32B32_SINT", 1, 1, 12, Plain, 3, [c(Signed, 32, false, true), c(Signed, 32, false, true), c(Signed, 32, false, true), NC], [0, 1, 2, 5], Rgb),
    f(200, "R32G32B32A32_SINT", 1, 1, 16, Plain, 4, [c(Signed, 32, false, true), c(Signed, 32, false, true), c(Signed, 32, false, true), c(Signed, 32, false, true)], [0, 1, 2, 3], Rgb),
    f(201, "A8_UINT", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(202, "I8_UINT", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(203, "L8_UINT", 1, 1, 1, Plain, 1, [c(Unsigned, 8, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(204, "L8A8_UINT", 1, 1, 2, Plain, 2, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(205, "A8_SINT", 1, 1, 1, Plain, 1, [c(Signed, 8, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(206, "I8_SINT", 1, 1, 1, Plain, 1, [c(Signed, 8, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(207, "L8_SINT", 1, 1, 1, Plain, 1, [c(Signed, 8, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(208, "L8A8_SINT", 1, 1, 2, Plain, 2, [c(Signed, 8, false, true), c(Signed, 8, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(209, "A16_UINT", 1, 1, 2, Plain, 1, [c(Unsigned, 16, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(210, "I16_UINT", 1, 1, 2, Plain, 1, [c(Unsigned, 16, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(211, "L16_UINT", 1, 1, 2, Plain, 1, [c(Unsigned, 16, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(212, "L16A16_UINT", 1, 1, 4, Plain, 2, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(213, "A16_SINT", 1, 1, 2, Plain, 1, [c(Signed, 16, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(214, "I16_SINT", 1, 1, 2, Plain, 1, [c(Signed, 16, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(215, "L16_SINT", 1, 1, 2, Plain, 1, [c(Signed, 16, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(216, "L16A16_SINT", 1, 1, 4, Plain, 2, [c(Signed, 16, false, true), c(Signed, 16, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(217, "A32_UINT", 1, 1, 4, Plain, 1, [c(Unsigned, 32, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(218, "I32_UINT", 1, 1, 4, Plain, 1, [c(Unsigned, 32, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(219, "L32_UINT", 1, 1, 4, Plain, 1, [c(Unsigned, 32, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(220, "L32A32_UINT", 1, 1, 8, Plain, 2, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(221, "A32_SINT", 1, 1, 4, Plain, 1, [c(Signed, 32, false, true), NC, NC, NC], [4, 4, 4, 0], Rgb),
    f(222, "I32_SINT", 1, 1, 4, Plain, 1, [c(Signed, 32, false, true), NC, NC, NC], [0, 0, 0, 0], Rgb),
    f(223, "L32_SINT", 1, 1, 4, Plain, 1, [c(Signed, 32, false, true), NC, NC, NC], [0, 0, 0, 5], Rgb),
    f(224, "L32A32_SINT", 1, 1, 8, Plain, 2, [c(Signed, 32, false, true), c(Signed, 32, false, true), NC, NC], [0, 0, 0, 1], Rgb),
    f(225, "B10G10R10A2_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 2, false, true)], [2, 1, 0, 3], Rgb),
    f(226, "ETC1_RGB8", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(227, "R8G8_R8B8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [2, 1, 0, 5], Rgb),
    f(228, "G8R8_B8R8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [2, 1, 0, 5], Rgb),
    f(229, "R8G8B8X8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Void, 8, false, false)], [0, 1, 2, 5], Rgb),
    f(230, "R8G8B8X8_SRGB", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Void, 8, false, false)], [0, 1, 2, 5], Srgb),
    f(231, "R8G8B8X8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Void, 8, false, false)], [0, 1, 2, 5], Rgb),
    f(232, "R8G8B8X8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Void, 8, false, false)], [0, 1, 2, 5], Rgb),
    f(233, "B10G10R10X2_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Void, 2, false, false)], [2, 1, 0, 5], Rgb),
    f(234, "R16G16B16X16_UNORM", 1, 1, 8, Plain, 4, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Void, 16, false, false)], [0, 1, 2, 5], Rgb),
    f(235, "R16G16B16X16_SNORM", 1, 1, 8, Plain, 4, [c(Signed, 16, true, false), c(Signed, 16, true, false), c(Signed, 16, true, false), c(Void, 16, false, false)], [0, 1, 2, 5], Rgb),
    f(236, "R16G16B16X16_FLOAT", 1, 1, 8, Plain, 4, [c(Float, 16, false, false), c(Float, 16, false, false), c(Float, 16, false, false), c(Void, 16, false, false)], [0, 1, 2, 5], Rgb),
    f(237, "R16G16B16X16_UINT", 1, 1, 8, Plain, 4, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), c(Void, 16, false, false)], [0, 1, 2, 5], Rgb),
    f(238, "R16G16B16X16_SINT", 1, 1, 8, Plain, 4, [c(Signed, 16, false, true), c(Signed, 16, false, true), c(Signed, 16, false, true), c(Void, 16, false, false)], [0, 1, 2, 5], Rgb),
    f(239, "R32G32B32X32_FLOAT", 1, 1, 16, Plain, 4, [c(Float, 32, false, false), c(Float, 32, false, false), c(Float, 32, false, false), c(Void, 32, false, false)], [0, 1, 2, 5], Rgb),
    f(240, "R32G32B32X32_UINT", 1, 1, 16, Plain, 4, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), c(Void, 32, false, false)], [0, 1, 2, 5], Rgb),
    f(241, "R32G32B32X32_SINT", 1, 1, 16, Plain, 4, [c(Signed, 32, false, true), c(Signed, 32, false, true), c(Signed, 32, false, true), c(Void, 32, false, false)], [0, 1, 2, 5], Rgb),
    f(242, "R8A8_SNORM", 1, 1, 2, Plain, 2, [c(Signed, 8, true, false), c(Signed, 8, true, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(243, "R16A16_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(244, "R16A16_SNORM", 1, 1, 4, Plain, 2, [c(Signed, 16, true, false), c(Signed, 16, true, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(245, "R16A16_FLOAT", 1, 1, 4, Plain, 2, [c(Float, 16, false, false), c(Float, 16, false, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(246, "R32A32_FLOAT", 1, 1, 8, Plain, 2, [c(Float, 32, false, false), c(Float, 32, false, false), NC, NC], [0, 4, 4, 1], Rgb),
    f(247, "R8A8_UINT", 1, 1, 2, Plain, 2, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(248, "R8A8_SINT", 1, 1, 2, Plain, 2, [c(Signed, 8, false, true), c(Signed, 8, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(249, "R16A16_UINT", 1, 1, 4, Plain, 2, [c(Unsigned, 16, false, true), c(Unsigned, 16, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(250, "R16A16_SINT", 1, 1, 4, Plain, 2, [c(Signed, 16, false, true), c(Signed, 16, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(251, "R32A32_UINT", 1, 1, 8, Plain, 2, [c(Unsigned, 32, false, true), c(Unsigned, 32, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(252, "R32A32_SINT", 1, 1, 8, Plain, 2, [c(Signed, 32, false, true), c(Signed, 32, false, true), NC, NC], [0, 4, 4, 1], Rgb),
    f(253, "R10G10B10A2_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 2, false, true)], [0, 1, 2, 3], Rgb),
    f(254, "B5G6R5_SRGB", 1, 1, 2, Plain, 3, [c(Unsigned, 5, true, false), c(Unsigned, 6, true, false), c(Unsigned, 5, true, false), NC], [2, 1, 0, 5], Srgb),
    f(255, "BPTC_RGBA_UNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(256, "BPTC_SRGBA", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(257, "BPTC_RGB_FLOAT", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(258, "BPTC_RGB_UFLOAT", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(263, "G8R8_UNORM", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [1, 0, 4, 5], Rgb),
    f(264, "G8R8_SNORM", 1, 1, 2, Plain, 2, [c(Signed, 8, true, false), c(Signed, 8, true, false), NC, NC], [1, 0, 4, 5], Rgb),
    f(265, "G16R16_UNORM", 1, 1, 4, Plain, 2, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), NC, NC], [1, 0, 4, 5], Rgb),
    f(266, "G16R16_SNORM", 1, 1, 4, Plain, 2, [c(Signed, 16, true, false), c(Signed, 16, true, false), NC, NC], [1, 0, 4, 5], Rgb),
    f(267, "A8B8G8R8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [3, 2, 1, 0], Rgb),
    f(268, "X8B8G8R8_SNORM", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [3, 2, 1, 5], Rgb),
    f(269, "ETC2_RGB8", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(270, "ETC2_SRGB8", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Srgb),
    f(271, "ETC2_RGB8A1", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(272, "ETC2_SRGB8A1", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(273, "ETC2_RGBA8", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(274, "ETC2_SRGBA8", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(275, "ETC2_R11_UNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(276, "ETC2_R11_SNORM", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(277, "ETC2_RG11_UNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 4, 5], Rgb),
    f(278, "ETC2_RG11_SNORM", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 4, 5], Rgb),
    f(279, "ASTC_4x4", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(280, "ASTC_5x4", 5, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(281, "ASTC_5x5", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(282, "ASTC_6x5", 6, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(283, "ASTC_6x6", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(284, "ASTC_8x5", 8, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(285, "ASTC_8x6", 8, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(286, "ASTC_8x8", 8, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(287, "ASTC_10x5", 10, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(288, "ASTC_10x6", 10, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(289, "ASTC_10x8", 10, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(290, "ASTC_10x10", 10, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(291, "ASTC_12x10", 12, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(292, "ASTC_12x12", 12, 12, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(293, "ASTC_4x4_SRGB", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(294, "ASTC_5x4_SRGB", 5, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(295, "ASTC_5x5_SRGB", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(296, "ASTC_6x5_SRGB", 6, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(297, "ASTC_6x6_SRGB", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(298, "ASTC_8x5_SRGB", 8, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(299, "ASTC_8x6_SRGB", 8, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(300, "ASTC_8x8_SRGB", 8, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(301, "ASTC_10x5_SRGB", 10, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(302, "ASTC_10x6_SRGB", 10, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(303, "ASTC_10x8_SRGB", 10, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(304, "ASTC_10x10_SRGB", 10, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(305, "ASTC_12x10_SRGB", 12, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(306, "ASTC_12x12_SRGB", 12, 12, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(308, "R10G10B10X2_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Void, 2, false, false)], [0, 1, 2, 5], Rgb),
    f(311, "A4B4G4R4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false)], [3, 2, 1, 0], Rgb),
    f(312, "R8_SRGB", 1, 1, 1, Plain, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 4, 4, 5], Srgb),
    f(313, "R8G8_SRGB", 1, 1, 2, Plain, 2, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC, NC], [0, 1, 4, 5], Srgb),
    f(314, "X6Y10_X6U10X6V10_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(315, "X4Y12_X4U12X4V12_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(316, "Y16_U16V16_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(317, "B8G8R8_UNORM", 1, 1, 3, Plain, 3, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC], [2, 1, 0, 5], Rgb),
    f(318, "R3G3B2_UNORM", 1, 1, 1, Plain, 3, [c(Unsigned, 3, true, false), c(Unsigned, 3, true, false), c(Unsigned, 2, true, false), NC], [0, 1, 2, 5], Rgb),
    f(319, "R4G4B4A4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false)], [0, 1, 2, 3], Rgb),
    f(320, "R5G5B5A1_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 1, true, false)], [0, 1, 2, 3], Rgb),
    f(321, "R5G6B5_UNORM", 1, 1, 2, Plain, 3, [c(Unsigned, 5, true, false), c(Unsigned, 6, true, false), c(Unsigned, 5, true, false), NC], [0, 1, 2, 5], Rgb),
    f(322, "Y8_400_UNORM", 1, 1, 1, Other, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 4, 4, 5], Yuv),
    f(323, "Y8_U8_V8_444_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(324, "Y8_U8_V8_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(325, "Y8_U8V8_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(326, "Y8_UNORM", 1, 1, 1, Other, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 4, 4, 5], Yuv),
    f(327, "Y8V8Y8U8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Yuv),
    f(328, "Z16_UNORM_S8_UINT", 1, 1, 3, Plain, 2, [c(Unsigned, 16, true, false), c(Unsigned, 8, false, true), NC, NC], [0, 1, 6, 6], Zs),
    f(329, "Z24_UNORM_S8_UINT_AS_R8G8B8A8", 1, 1, 4, Plain, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 3], Rgb),
    f(330, "A1B5G5R5_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 1, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true)], [3, 2, 1, 0], Rgb),
    f(331, "A1B5G5R5_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 1, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false)], [3, 2, 1, 0], Rgb),
    f(332, "A1R5G5B5_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 1, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true)], [1, 2, 3, 0], Rgb),
    f(333, "A1R5G5B5_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 1, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false)], [1, 2, 3, 0], Rgb),
    f(334, "A2B10G10R10_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 2, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true)], [3, 2, 1, 0], Rgb),
    f(335, "A2B10G10R10_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 2, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false)], [3, 2, 1, 0], Rgb),
    f(336, "A2R10G10B10_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 2, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true), c(Unsigned, 10, false, true)], [1, 2, 3, 0], Rgb),
    f(337, "A2R10G10B10_UNORM", 1, 1, 4, Plain, 4, [c(Unsigned, 2, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false)], [1, 2, 3, 0], Rgb),
    f(338, "A4B4G4R4_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true)], [3, 2, 1, 0], Rgb),
    f(339, "A4R4G4B4_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true)], [1, 2, 3, 0], Rgb),
    f(340, "A4R4G4B4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false)], [1, 2, 3, 0], Rgb),
    f(341, "A8B8G8R8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [3, 2, 1, 0], Rgb),
    f(342, "A8B8G8R8_SSCALED", 1, 1, 4, Plain, 4, [c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false)], [3, 2, 1, 0], Rgb),
    f(343, "A8B8G8R8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true)], [3, 2, 1, 0], Rgb),
    f(344, "A8B8G8R8_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false)], [3, 2, 1, 0], Rgb),
    f(345, "A8R8G8B8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [1, 2, 3, 0], Rgb),
    f(346, "A8R8G8B8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [1, 2, 3, 0], Rgb),
    f(347, "A8R8G8B8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true)], [1, 2, 3, 0], Rgb),
    f(348, "ASTC_3x3x3", 3, 3, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(349, "ASTC_3x3x3_SRGB", 3, 3, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(350, "ASTC_4x3x3", 4, 3, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(351, "ASTC_4x3x3_SRGB", 4, 3, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(352, "ASTC_4x4x3", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(353, "ASTC_4x4x3_SRGB", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(354, "ASTC_4x4x4", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(355, "ASTC_4x4x4_SRGB", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(356, "ASTC_5x4x4", 5, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(357, "ASTC_5x4x4_SRGB", 5, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(358, "ASTC_5x5x4", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(359, "ASTC_5x5x4_SRGB", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(360, "ASTC_5x5x5", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(361, "ASTC_5x5x5_SRGB", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(362, "ASTC_6x5x5", 6, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(363, "ASTC_6x5x5_SRGB", 6, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(364, "ASTC_6x6x5", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(365, "ASTC_6x6x5_SRGB", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(366, "ASTC_6x6x6", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(367, "ASTC_6x6x6_SRGB", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Srgb),
    f(368, "ATC_RGB", 4, 4, 8, Compressed, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(369, "ATC_RGBA_EXPLICIT", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(370, "ATC_RGBA_INTERPOLATED", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(371, "A8Y8U8V8_444_UNORM", 4, 4, 1, Other, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(372, "B10G10R10A2_SINT", 1, 1, 4, Plain, 4, [c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 2, false, true)], [2, 1, 0, 3], Rgb),
    f(373, "B10G10R10X2_SINT", 1, 1, 4, Plain, 4, [c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 10, false, true), c(Void, 2, false, false)], [2, 1, 0, 5], Rgb),
    f(374, "B10G10R10X2_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 10, true, false), c(Signed, 10, true, false), c(Signed, 10, true, false), c(Void, 2, false, false)], [2, 1, 0, 5], Rgb),
    f(375, "B2G3R3_UINT", 1, 1, 1, Plain, 3, [c(Unsigned, 2, false, true), c(Unsigned, 3, false, true), c(Unsigned, 3, false, true), NC], [2, 1, 0, 5], Rgb),
    f(376, "B4G4R4A4_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true)], [2, 1, 0, 3], Rgb),
    f(377, "B5G5R5A1_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 1, false, true)], [2, 1, 0, 3], Rgb),
    f(378, "B5G6R5_UINT", 1, 1, 2, Plain, 3, [c(Unsigned, 5, false, true), c(Unsigned, 6, false, true), c(Unsigned, 5, false, true), NC], [2, 1, 0, 5], Rgb),
    f(379, "B8G8R8A8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [2, 1, 0, 3], Rgb),
    f(380, "B8G8R8A8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [2, 1, 0, 3], Rgb),
    f(381, "B8G8R8A8_SSCALED", 1, 1, 4, Plain, 4, [c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false)], [2, 1, 0, 3], Rgb),
    f(382, "B8G8R8A8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true)], [2, 1, 0, 3], Rgb),
    f(383, "B8G8R8A8_USCALED", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false)], [2, 1, 0, 3], Rgb),
    f(384, "B8G8_R8G8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Rgb),
    f(385, "B8G8R8_SINT", 1, 1, 3, Plain, 3, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), NC], [2, 1, 0, 5], Rgb),
    f(386, "B8G8R8_SNORM", 1, 1, 3, Plain, 3, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), NC], [2, 1, 0, 5], Rgb),
    f(387, "B8G8R8_SRGB", 1, 1, 3, Plain, 3, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), NC], [2, 1, 0, 5], Srgb),
    f(388, "B8G8R8_SSCALED", 1, 1, 3, Plain, 3, [c(Signed, 8, false, false), c(Signed, 8, false, false), c(Signed, 8, false, false), NC], [2, 1, 0, 5], Rgb),
    f(389, "B8G8R8_UINT", 1, 1, 3, Plain, 3, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), NC], [2, 1, 0, 5], Rgb),
    f(390, "B8G8R8_USCALED", 1, 1, 3, Plain, 3, [c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), c(Unsigned, 8, false, false), NC], [2, 1, 0, 5], Rgb),
    f(391, "B8G8R8X8_SINT", 1, 1, 4, Plain, 4, [c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Void, 8, false, false)], [2, 1, 0, 5], Rgb),
    f(392, "B8G8R8X8_SNORM", 1, 1, 4, Plain, 4, [c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Void, 8, false, false)], [2, 1, 0, 5], Rgb),
    f(393, "B8G8R8X8_UINT", 1, 1, 4, Plain, 4, [c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Unsigned, 8, false, true), c(Void, 8, false, false)], [2, 1, 0, 5], Rgb),
    f(394, "B8R8_G8R8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 0, 2, 5], Rgb),
    f(395, "FXT1_RGB", 8, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(396, "FXT1_RGBA", 8, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(397, "G16R16_SINT", 1, 1, 4, Plain, 2, [c(Signed, 16, false, true), c(Signed, 16, false, true), NC, NC], [1, 0, 4, 5], Rgb),
    f(398, "G8B8_G8R8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Rgb),
    f(399, "G8_B8_R8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(400, "G8_B8R8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(401, "G8R8_SINT", 1, 1, 2, Plain, 2, [c(Signed, 8, false, true), c(Signed, 8, false, true), NC, NC], [1, 0, 4, 5], Rgb),
    f(402, "Y10Y10Y10X2_U10V10U10X2V10U10V10X2_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(403, "R10G10B10A2_SINT", 1, 1, 4, Plain, 4, [c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 2, false, true)], [0, 1, 2, 3], Rgb),
    f(404, "R10G10B10X2_SINT", 1, 1, 4, Plain, 4, [c(Signed, 10, false, true), c(Signed, 10, false, true), c(Signed, 10, false, true), c(Void, 2, false, false)], [0, 1, 2, 5], Rgb),
    f(405, "R3G3B2_UINT", 1, 1, 1, Plain, 3, [c(Unsigned, 3, false, true), c(Unsigned, 3, false, true), c(Unsigned, 2, false, true), NC], [0, 1, 2, 5], Rgb),
    f(406, "R4G4B4A4_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true), c(Unsigned, 4, false, true)], [0, 1, 2, 3], Rgb),
    f(407, "R4G4B4X4_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Unsigned, 4, true, false), c(Void, 4, false, false)], [0, 1, 2, 5], Rgb),
    f(408, "R5G5B5A1_UINT", 1, 1, 2, Plain, 4, [c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 5, false, true), c(Unsigned, 1, false, true)], [0, 1, 2, 3], Rgb),
    f(409, "R5G5B5X1_UNORM", 1, 1, 2, Plain, 4, [c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Void, 1, false, false)], [0, 1, 2, 5], Rgb),
    f(410, "R5G6B5_SRGB", 1, 1, 2, Plain, 3, [c(Unsigned, 5, true, false), c(Unsigned, 6, true, false), c(Unsigned, 5, true, false), NC], [0, 1, 2, 5], Srgb),
    f(411, "R5G6B5_UINT", 1, 1, 2, Plain, 3, [c(Unsigned, 5, false, true), c(Unsigned, 6, false, true), c(Unsigned, 5, false, true), NC], [0, 1, 2, 5], Rgb),
    f(412, "R64G64B64A64_SINT", 1, 1, 32, Plain, 4, [c(Signed, 64, false, true), c(Signed, 64, false, true), c(Signed, 64, false, true), c(Signed, 64, false, true)], [0, 1, 2, 3], Rgb),
    f(413, "R64G64B64A64_UINT", 1, 1, 32, Plain, 4, [c(Unsigned, 64, false, true), c(Unsigned, 64, false, true), c(Unsigned, 64, false, true), c(Unsigned, 64, false, true)], [0, 1, 2, 3], Rgb),
    f(414, "R64G64B64_SINT", 1, 1, 24, Plain, 3, [c(Signed, 64, false, true), c(Signed, 64, false, true), c(Signed, 64, false, true), NC], [0, 1, 2, 5], Rgb),
    f(415, "R64G64B64_UINT", 1, 1, 24, Plain, 3, [c(Unsigned, 64, false, true), c(Unsigned, 64, false, true), c(Unsigned, 64, false, true), NC], [0, 1, 2, 5], Rgb),
    f(416, "R64G64_SINT", 1, 1, 16, Plain, 2, [c(Signed, 64, false, true), c(Signed, 64, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(417, "R64G64_UINT", 1, 1, 16, Plain, 2, [c(Unsigned, 64, false, true), c(Unsigned, 64, false, true), NC, NC], [0, 1, 4, 5], Rgb),
    f(418, "R64_SINT", 1, 1, 8, Plain, 1, [c(Signed, 64, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(419, "R64_UINT", 1, 1, 8, Plain, 1, [c(Unsigned, 64, false, true), NC, NC, NC], [0, 4, 4, 5], Rgb),
    f(420, "R8_B8_G8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(421, "R8_B8G8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(422, "R8B8_R8G8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [1, 0, 2, 5], Rgb),
    f(423, "R8_G8_B8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(424, "R8_G8B8_420_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(425, "R8_G8_B8_444_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(426, "V8Y8U8Y8_422_UNORM", 2, 1, 4, Subsampled, 4, [c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false), c(Unsigned, 8, true, false)], [0, 1, 2, 5], Yuv),
    f(427, "X1B5G5R5_UNORM", 1, 1, 2, Plain, 4, [c(Void, 1, false, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false)], [3, 2, 1, 5], Rgb),
    f(428, "X1R5G5B5_UNORM", 1, 1, 2, Plain, 4, [c(Void, 1, false, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false), c(Unsigned, 5, true, false)], [1, 2, 3, 5], Rgb),
    f(429, "X8Y8U8V8_444_UNORM", 4, 4, 1, Other, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 5], Yuv),
    f(430, "X8B8G8R8_SINT", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [3, 2, 1, 5], Rgb),
    f(431, "X8R8G8B8_SINT", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Signed, 8, false, true), c(Signed, 8, false, true), c(Signed, 8, false, true)], [1, 2, 3, 5], Rgb),
    f(432, "X8R8G8B8_SNORM", 1, 1, 4, Plain, 4, [c(Void, 8, false, false), c(Signed, 8, true, false), c(Signed, 8, true, false), c(Signed, 8, true, false)], [1, 2, 3, 5], Rgb),
    f(433, "Y16_U16_V16_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(434, "Y16_U16_V16_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(435, "Y16_U16V16_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(436, "Y16_U16_V16_444_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(437, "X6Y10X6U10X6Y10X6V10_422_UNORM", 2, 1, 8, Subsampled, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Yuv),
    f(438, "X4Y12X4U12X4Y12X4V12_422_UNORM", 2, 1, 8, Subsampled, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Yuv),
    f(439, "Y16U16Y16V16_422_UNORM", 2, 1, 8, Subsampled, 1, [c(Void, 64, false, false), NC, NC, NC], [0, 1, 2, 5], Yuv),
    f(440, "U10Y10V10A2_444_UNORM", 1, 1, 4, Other, 4, [c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 10, true, false), c(Unsigned, 2, true, false)], [1, 2, 0, 3], Yuv),
    f(441, "X4U12X4Y12X4V12X4A12_444_UNORM", 1, 1, 8, Other, 4, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false)], [1, 2, 0, 3], Yuv),
    f(442, "U16Y16V16A16_444_UNORM", 1, 1, 8, Other, 4, [c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false), c(Unsigned, 16, true, false)], [1, 2, 0, 3], Yuv),
    f(443, "Y10_U10V10_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(444, "Y10_U10V10_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(445, "Y8_U8_V8_440_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(446, "R10_G10B10_420_UNORM", 4, 1, 5, Planar, 1, [c(Unsigned, 40, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(447, "R10_G10B10_422_UNORM", 4, 1, 5, Planar, 1, [c(Unsigned, 40, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(448, "X6G10_X6B10X6R10_420_UNORM", 1, 1, 2, Planar, 2, [c(Void, 6, false, false), c(Unsigned, 10, true, false), NC, NC], [0, 1, 2, 3], Rgb),
    f(449, "X4G12_X4B12X4R12_420_UNORM", 1, 1, 2, Planar, 2, [c(Void, 4, false, false), c(Unsigned, 12, true, false), NC, NC], [0, 1, 2, 3], Rgb),
    f(450, "X6R10_UNORM", 1, 1, 2, Plain, 2, [c(Void, 6, false, false), c(Unsigned, 10, true, false), NC, NC], [1, 4, 4, 5], Rgb),
    f(451, "X6R10X6G10_UNORM", 1, 1, 4, Plain, 4, [c(Void, 6, false, false), c(Unsigned, 10, true, false), c(Void, 6, false, false), c(Unsigned, 10, true, false)], [1, 3, 4, 5], Rgb),
    f(452, "X4R12_UNORM", 1, 1, 2, Plain, 2, [c(Void, 4, false, false), c(Unsigned, 12, true, false), NC, NC], [1, 4, 4, 5], Rgb),
    f(453, "X4R12X4G12_UNORM", 1, 1, 4, Plain, 4, [c(Void, 4, false, false), c(Unsigned, 12, true, false), c(Void, 4, false, false), c(Unsigned, 12, true, false)], [1, 3, 4, 5], Rgb),
    f(454, "R8_G8B8_422_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(455, "R8_B8G8_422_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(456, "G8_B8R8_422_UNORM", 1, 1, 1, Planar, 1, [c(Unsigned, 8, true, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(457, "ASTC_4x4_FLOAT", 4, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(458, "ASTC_5x4_FLOAT", 5, 4, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(459, "ASTC_5x5_FLOAT", 5, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(460, "ASTC_6x5_FLOAT", 6, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(461, "ASTC_6x6_FLOAT", 6, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(462, "ASTC_8x5_FLOAT", 8, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(463, "ASTC_8x6_FLOAT", 8, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(464, "ASTC_8x8_FLOAT", 8, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(465, "ASTC_10x5_FLOAT", 10, 5, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(466, "ASTC_10x6_FLOAT", 10, 6, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(467, "ASTC_10x8_FLOAT", 10, 8, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(468, "ASTC_10x10_FLOAT", 10, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(469, "ASTC_12x10_FLOAT", 12, 10, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(470, "ASTC_12x12_FLOAT", 12, 12, 16, Compressed, 1, [c(Void, 128, false, false), NC, NC, NC], [0, 1, 2, 3], Rgb),
    f(471, "Y8U8V8_420_UNORM_PACKED", 1, 1, 0, Subsampled, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(472, "Y10U10V10_420_UNORM_PACKED", 1, 1, 0, Subsampled, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(473, "R8G8B8_420_UNORM_PACKED", 2, 2, 6, Subsampled, 1, [c(Void, 48, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(474, "R10G10B10_420_UNORM_PACKED", 4, 2, 15, Subsampled, 1, [c(Void, 120, false, false), NC, NC, NC], [0, 1, 2, 5], Rgb),
    f(475, "Y10X6_U10X6_V10X6_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(476, "Y10X6_U10X6_V10X6_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(477, "Y10X6_U10X6_V10X6_444_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(478, "Y12X4_U12X4_V12X4_420_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(479, "Y12X4_U12X4_V12X4_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(480, "Y12X4_U12X4_V12X4_444_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
    f(481, "X6Y10_X6U10X6V10_422_UNORM", 1, 1, 0, Planar, 0, [NC, NC, NC, NC], [0, 1, 2, 3], Yuv),
];
