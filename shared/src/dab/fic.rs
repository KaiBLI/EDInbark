use crate::utils;
use serde::Serialize;
use thiserror::Error;

use super::tables;

#[derive(Debug, Serialize)]
pub struct Subchannel {
    pub id: u8,
    pub start: usize,
    pub size: Option<usize>,
    pub pl: Option<String>,
    pub bitrate: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Fig0 {
    cn: bool,
    oe: bool,
    pd: bool,
    ext: u8,
}

#[derive(Debug, Serialize)]
pub struct Fig1 {
    charset: u8,
    oe: bool,
    ext: u8,
}

// FIG 0s
#[derive(Debug, Serialize)]
pub struct Fig0_0 {
    base: Fig0,
    pub eid: u16,
    pub al_flag: bool,
}
impl Fig0_0 {
    // FIG 0/0 - Ensemble information (MCI)
    // EID and alarm flag only
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // 16-bit Ensemble ID (Big-Endian)
        let eid = u16::from_be_bytes([data[0], data[1]]);

        // alarm flag (bit 5 of data[2])
        let al_flag = (data[2] & 0x20) != 0;

        // log::debug!("FIG0/0: EID: 0x{:04X}, AL: {}", eid, al_flag);

        Ok(Self { base, eid, al_flag })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_1 {
    base: Fig0,
    pub subchannels: Vec<Subchannel>,
}

impl Fig0_1 {
    // FIG 0/1 - Sub-channel organization (MCI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        let mut offset = 0;
        let mut subchannels = Vec::new();

        while offset < data.len() {
            if offset + 2 > data.len() {
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let id = data[offset] >> 2;
            let start = ((data[offset] & 0x03) as usize) << 8 | data[offset + 1] as usize;
            offset += 2;

            let mut size = None;
            let mut pl = None;
            let mut bitrate = None;

            let short_long_form = data.get(offset).map(|&b| b & 0x80 != 0).unwrap_or(false);

            if short_long_form {
                // long form
                if offset + 1 >= data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }

                let option = (data[offset] & 0x70) >> 4;
                let pl_index = (data[offset] & 0x0C) >> 2;
                let subch_size = ((data[offset] & 0x03) as usize) << 8 | data[offset + 1] as usize;
                offset += 2;

                match option {
                    0b000 => {
                        size = Some(subch_size);
                        pl = Some(format!("EEP {}-A", pl_index + 1));
                        bitrate = Some(subch_size / EEP_A_SIZE_FACTORS[pl_index as usize] * 8);
                    }
                    0b001 => {
                        size = Some(subch_size);
                        pl = Some(format!("EEP {}-B", pl_index + 1));
                        bitrate = Some(subch_size / EEP_B_SIZE_FACTORS[pl_index as usize] * 32);
                    }
                    _ => {}
                }
            } else {
                // short form
                let table_switch = data.get(offset).map(|&b| b & 0x40 != 0).unwrap_or(false);
                if !table_switch {
                    let table_index = (data[offset] & 0x3F) as usize;
                    if table_index < UEP_SIZES.len() {
                        size = Some(UEP_SIZES[table_index]);
                        pl = Some(format!("UEP {}", UEP_PLS[table_index]));
                        bitrate = Some(UEP_BITRATES[table_index]);
                    }
                }
                offset += 1;
            }

            // Ignore sc_id > 30
            if id <= 30 {
                subchannels.push(Subchannel {
                    id,
                    start,
                    size,
                    pl,
                    bitrate,
                });
            }

            // if id >= 30 {
            //     println!("SCID: {} - start: {} size: {:?} bitrate: {:?}", id, start, size, bitrate);
            // }
        }

        Ok(Self { base, subchannels })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_2 {
    base: Fig0,
    pub services: Vec<ServiceOrganization>,
}

/// One service of FIG 0/2. All components of a service are signalled together
/// in one field (EN 300 401, clause 6.3.1): a component missing here is no
/// longer part of the service.
#[derive(Debug, Serialize)]
pub struct ServiceOrganization {
    pub sid: u16,
    /// all components except conditional access (CA) ones
    pub components: Vec<ServiceComponent>,
}

#[derive(Debug, Serialize)]
pub struct ServiceComponent {
    pub tmid: u8,
    /// ASCTy (TMId 0) / DSCTy (TMId 1) - 6 bits. 0 for TMId 3 (packet mode).
    pub ascty: u8,
    /// SubChId - stream mode (TMId 0 / 1) only
    pub subchid: Option<u8>,
    /// SCId - packet mode (TMId 3) only
    pub scid: Option<u16>,
    /// P/S flag: primary (true) or secondary (false) service component
    pub primary: bool,
    pub ca: bool,
}

impl Fig0_2 {
    // FIG 0/2 - Basic service and service component definition (MCI), clause 6.3.1
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        // data services (P/D = 1) use 32-bit SIds: not modelled (yet)
        if base.pd {
            return Ok(Self {
                base,
                services: Vec::new(),
            });
        }

        let mut offset = 0;
        let mut services = Vec::new();

        while offset < data.len() {
            // SId (16 bit), Rfa (1), CAId (3), number of service components (4)
            if offset + 3 > data.len() {
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let sid = u16::from_be_bytes([data[offset], data[offset + 1]]);
            let num_components = data[offset + 2] & 0x0F;
            offset += 3;

            let mut components = Vec::new();

            for _ in 0..num_components {
                if offset + 2 > data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }

                let (b0, b1) = (data[offset], data[offset + 1]);
                offset += 2;

                let tmid = b0 >> 6; // transport mechanism ID
                let primary = (b1 & 0x02) != 0; // P/S flag
                let ca = (b1 & 0x01) != 0; // conditional access flag

                let (ascty, subchid, scid) = match tmid {
                    // stream mode audio / data: ASCTy / DSCTy (6), SubChId (6)
                    //  ASCTy  0: DAB  (MPEG-1/2 Audio Layer II)
                    //  ASCTy 63: DAB+ (HE-AAC v2)
                    0 | 1 => (b0 & 0x3F, Some(b1 >> 2), None),
                    // packet mode data: SCId (12)
                    3 => (0, None, Some((((b0 & 0x3F) as u16) << 6) | (b1 >> 2) as u16)),
                    // reserved
                    _ => continue,
                };

                // ignore CA (Conditional Access) components
                if !ca {
                    components.push(ServiceComponent {
                        tmid,
                        ascty,
                        subchid,
                        scid,
                        primary,
                        ca,
                    });
                }
            }

            services.push(ServiceOrganization { sid, components });
        }

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_3 {
    base: Fig0,
    pub scid: u16,           // 12 bits
    pub rfa: u8,             // 3 bits
    pub scca_flag: bool,     // 1 bit
    pub dg_flag: bool,       // 1 bit
    pub rfu: bool,           // 1 bit
    pub dscty: u8,           // 6 bits
    pub subchid: u8,         // 6 bits
    pub packet_address: u16, // 10 bits
    pub scca: Option<u16>,   // present if scca_flag
}

impl Fig0_3 {
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 5 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let b0 = data[0];
        let b1 = data[1];
        let b2 = data[2];
        let b3 = data[3];
        let b4 = data[4];

        let scid = ((b0 as u16) << 4) | ((b1 as u16) >> 4);
        let rfa = (b1 & 0x0E) >> 1;
        let scca_flag = (b1 & 0x01) != 0;

        let dg_flag = (b2 & 0x80) != 0;
        let rfu = (b2 & 0x40) != 0;
        let dscty = b2 & 0x3F;

        let subchid = (b3 >> 2) & 0x3F;
        let packet_address = (((b3 & 0x03) as u16) << 8) | (b4 as u16);

        let scca = if scca_flag {
            if data.len() < 7 {
                return Err(FigError::InvalidSize { l: data.len() });
            }
            Some(u16::from_be_bytes([data[5], data[6]]))
        } else {
            None
        };

        Ok(Self {
            base,
            scid,
            rfa,
            scca_flag,
            dg_flag,
            rfu,
            dscty,
            subchid,
            packet_address,
            scca,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_5 {
    base: Fig0,
    pub services: Vec<ServiceLanguage>,
}

#[derive(Debug, Serialize)]
pub struct ServiceLanguage {
    pub scid: u8,
    pub language: tables::Language,
}

impl Fig0_5 {
    // FIG 0/5 - Service component language (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 3 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let mut services = Vec::new();
        let mut offset = 0;

        while offset + 1 < data.len() {
            let byte = data[offset];
            let ls_flag = (byte & 0x80) != 0;

            if ls_flag {
                // long form — skip 3 bytes
                // log::debug!("FIG0/5: Long form detected, skipping 3 bytes");
                offset += 3;
                continue;
            }
            let msc_fic_flag = (byte & 0x40) != 0;
            if !msc_fic_flag {
                let scid = byte & 0x3F;
                let language = data[offset + 1];

                services.push(ServiceLanguage {
                    scid,
                    language: tables::Language::from(language),
                });
            }

            offset += 2;
        }

        // log::debug!("FIG0/5: {:?} - SVC: {:?}", base, services);
        // log::debug!("FIG0/5: SVC: {:?}", services);

        Ok(Self { base, services })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_8 {
    base: Fig0,
    pub components: Vec<ComponentGlobalDefinition>,
}

/// Links a service component - identified by SId + SCIdS - to its sub-channel
/// (short form) or packet mode SCId (long form).
#[derive(Debug, Serialize)]
pub struct ComponentGlobalDefinition {
    pub sid: u16,
    /// SCIdS: 0 for the primary component, a different non-zero value for
    /// each secondary component of the service.
    pub scids: u8,
    /// SubChId - short form (L/S = 0)
    pub subchid: Option<u8>,
    /// SCId - long form (L/S = 1)
    pub scid: Option<u16>,
}

impl Fig0_8 {
    // FIG 0/8 - Service component global definition (MCI), clause 6.3.5
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        // data services (P/D = 1) use 32-bit SIds: not modelled (yet)
        if base.pd {
            return Ok(Self {
                base,
                components: Vec::new(),
            });
        }

        let mut offset = 0;
        let mut components = Vec::new();

        while offset < data.len() {
            // SId (16), Ext flag (1), Rfa (3), SCIdS (4), first byte of the identifier
            if offset + 4 > data.len() {
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let sid = u16::from_be_bytes([data[offset], data[offset + 1]]);
            let ext_flag = (data[offset + 2] & 0x80) != 0;
            let scids = data[offset + 2] & 0x0F;
            offset += 3;

            let ls_flag = (data[offset] & 0x80) != 0;
            let (subchid, scid) = if ls_flag {
                // long form: L/S (1), Rfa (3), SCId (12)
                if offset + 2 > data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }
                let scid = u16::from_be_bytes([data[offset] & 0x0F, data[offset + 1]]);
                offset += 2;
                (None, Some(scid))
            } else {
                // short form: L/S (1), Rfu (1), SubChId (6)
                let subchid = data[offset] & 0x3F;
                offset += 1;
                (Some(subchid), None)
            };

            // optional 8-bit Rfa field
            if ext_flag {
                if offset + 1 > data.len() {
                    return Err(FigError::InvalidSize { l: data.len() });
                }
                offset += 1;
            }

            components.push(ComponentGlobalDefinition {
                sid,
                scids,
                subchid,
                scid,
            });
        }

        Ok(Self { base, components })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_9 {
    base: Fig0,
    lto: i32,
    ecc: u8,
    int_table_id: u8,
}

impl Fig0_9 {
    // FIG 0/9 - Country, LTO & International table (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 3 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // log::debug!("FIG0/9: {:?} - SVC: {:?} - {} bytes", base, data, data.len());

        let ext_flag = (data[0] & 0x80) != 0;
        let lto_raw = data[0] & 0x3F;
        let lto_sign = if (lto_raw & 0x20) == 0 { 1 } else { -1 };

        let lto_half_hours = lto_raw & 0x1F;

        let lto = lto_sign * (lto_half_hours as i32) / 2;
        let ecc = data[1];
        let int_table_id = data[2];

        // log::debug!("ECC: {} int_table_id: {}", ecc, int_table_id);

        /*
        Extended field: this n × 8-bit field shall contain one or more sub-fields, which define those services for which their
        ECC differs from that of the ensemble.
        */
        if ext_flag {
            let mut idx = 3;
            while idx + 3 <= data.len() {
                let byte = data[idx];
                let num_services = byte >> 6;
                let _ecc = data
                    .get(idx + 1)
                    .copied()
                    .ok_or(FigError::InvalidSize { l: data.len() })?;

                let mut sids = Vec::new();
                for i in 0..num_services {
                    let sid_offset = idx + 2 + (i as usize) * 2;
                    if sid_offset + 1 >= data.len() {
                        return Err(FigError::InvalidSize { l: data.len() });
                    }
                    let sid = u16::from_be_bytes([data[sid_offset], data[sid_offset + 1]]);
                    sids.push(sid);
                }

                let size = 2 + (num_services as usize) * 2;
                idx += size;

                // log::debug!("FIG0/9: Extended subfield: ecc: {} sids: {:?}", ecc, sids);

                // TODO: we somehow want to store this ;)
            }
        }

        // log::debug!("FIG0/9 ext: {} lto: {} ecc: {} int_table_id: {}", ext_flag, lto, ecc, int_table_id);

        Ok(Self {
            base,
            lto,
            ecc,
            int_table_id,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_10 {
    base: Fig0,
    pub mjd: u32,
    pub lsi: bool,
    pub utc_flag: bool,
    pub utc: DateTimeUTC,
}

#[derive(Debug, Serialize)]
pub enum DateTimeUTC {
    Short {
        year: i32,
        month: u8,
        day: u8,
        hours: u8,
        minutes: u8,
    },
    Long {
        year: i32,
        month: u8,
        day: u8,
        hours: u8,
        minutes: u8,
        seconds: u8,
        milliseconds: u16,
    },
}

impl Fig0_10 {
    // FIG 0/10 - Date & time (SI)
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 4 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        // log::debug!("FIG0/10: {:?} - SVC: {:?}", base, data);

        // correct MJD extraction: 17 bits from data[0], data[1], and top 2 bits of data[2]
        let mjd =
            (((data[0] & 0x7F) as u32) << 10) | ((data[1] as u32) << 2) | ((data[2] as u32) >> 6);

        // inline MJD > Gregorian date conversion. consider moving this to a another place..
        let mjd_f = mjd as f64;
        let y0 = ((mjd_f - 15078.2) / 365.25).floor();
        let m0 = ((mjd_f - 14956.1 - (y0 * 365.25).floor()) / 30.6001).floor();
        let d = (mjd_f - 14956.0 - (y0 * 365.25).floor() - (m0 * 30.6001).floor()) as u8;
        let k = if m0 == 14.0 || m0 == 15.0 { 1.0 } else { 0.0 };
        let year = (y0 + k) as i32 + 1900;
        let month = (m0 - 1.0 - k * 12.0) as u8;
        let day = d;

        let lsi = ((data[2] >> 5) & 0x01) != 0;
        let utc_flag = ((data[2] >> 3) & 0x01) != 0;

        let utc = if utc_flag {
            if data.len() < 6 {
                log::warn!(
                    "FIG0/10: Invalid size for long form UTC: {} bytes",
                    data.len()
                );
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let hour = ((data[2] & 0x07) << 2) | (data[3] >> 6);
            let minute = data[3] & 0x3F;
            let second = data[4] >> 2;
            let millisecond = ((data[4] & 0x03) as u16) << 8 | data[5] as u16;

            DateTimeUTC::Long {
                year,
                month,
                day,
                hours: hour,
                minutes: minute,
                seconds: second,
                milliseconds: millisecond,
            }
        } else {
            if data.len() < 6 {
                log::warn!(
                    "FIG0/10: Invalid size for short form UTC: {} bytes",
                    data.len()
                );
                return Err(FigError::InvalidSize { l: data.len() });
            }

            let b4 = data[4];
            let b5 = data[5];

            let hour = (b4 >> 3) & 0x1F;
            let minute = ((b4 & 0x07) << 3) | (b5 >> 5);

            DateTimeUTC::Short {
                year,
                month,
                day,
                hours: hour,
                minutes: minute,
            }
        };

        Ok(Self {
            base,
            mjd,
            lsi,
            utc_flag,
            utc,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Fig0_13 {
    base: Fig0,
    pub services: Vec<ServiceUA>,
}

#[derive(Debug, Serialize)]
pub struct ServiceUA {
    pub sid: u16,
    /// SCIdS: identifies the component within the service (0 = primary), as
    /// signalled in FIG 0/8. A value, not a bit mask.
    pub scids: u8,
    pub uas: Vec<tables::UserApplication>,
}

impl Fig0_13 {
    // FIG 0/13 - User application information (MCI), clause 6.3.6
    pub fn from_bytes(base: Fig0, data: &[u8]) -> Result<Self, FigError> {
        // data services (P/D = 1) use 32-bit SIds: not modelled (yet)
        if base.pd {
            return Ok(Self {
                base,
                services: Vec::new(),
            });
        }

        let mut services = Vec::new();
        let mut offset = 0;

        while offset + 3 <= data.len() {
            let sid = u16::from_be_bytes([data[offset], data[offset + 1]]);
            offset += 2;

            let scids = data[offset] >> 4;
            let num_uas = data[offset] & 0x0F;
            offset += 1;

            if num_uas == 0 {
                break;
            }

            if num_uas > 6 {
                log::warn!("FIG0/13: Invalid number of User Applications: {num_uas}");
                break;
            }

            let mut uas = Vec::new();

            for _ in 0..num_uas {
                if offset + 2 > data.len() {
                    log::warn!("FIG0/13: Unexpected end of buffer before UA entry");
                    break;
                }

                let ua_type = ((data[offset] as u16) << 3) | ((data[offset + 1] >> 5) as u16);
                let ua_data_length = data[offset + 1] & 0x1F;
                offset += 2;

                if offset + ua_data_length as usize > data.len() {
                    log::warn!(
                        "FIG0/13: UA data ({} bytes) exceeds buffer (remaining: {})",
                        ua_data_length,
                        data.len() - offset
                    );
                    break;
                }

                let _ua_data = &data[offset..offset + ua_data_length as usize];
                offset += ua_data_length as usize;

                uas.push(tables::UserApplication::from(ua_type));
            }

            services.push(ServiceUA { sid, scids, uas });
        }

        Ok(Self { base, services })
    }
}

// FIG 1s
#[derive(Debug, Serialize)]
pub struct Fig1_0 {
    base: Fig1,
    pub eid: u16,
    pub label: String,
    pub short_label: String,
}
impl Fig1_0 {
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        if data.len() < 18 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let eid = u16::from_be_bytes([data[0], data[1]]);
        let label = Self::convert_label_to_utf8(&data[2..18]);
        let short_label =
            Self::derive_short_label(&label, u16::from_be_bytes([data[16], data[17]]));

        Ok(Self {
            base,
            eid,
            label,
            short_label,
        })
    }

    fn convert_label_to_utf8(data: &[u8]) -> String {
        String::from_utf8_lossy(data).trim_end().to_string()
    }

    fn derive_short_label(label: &str, _mask: u16) -> String {
        label.to_string()
    }
}

#[derive(Debug, Serialize)]
pub struct Fig1_1 {
    base: Fig1,
    pub sid: u16,
    pub label: String,
    pub short_label: String,
}

impl Fig1_1 {
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        // SId (2), character field (16), character flag field (2)
        if data.len() < 20 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let sid = u16::from_be_bytes([data[0], data[1]]);
        let label_bytes = &data[2..18];
        let label = label_str(label_bytes);
        let short_label = short_label_str(label_bytes, u16::from_be_bytes([data[18], data[19]]));

        Ok(Self {
            base,
            sid,
            label,
            short_label,
        })
    }
}

fn label_str(label_bytes: &[u8]) -> String {
    String::from_utf8_lossy(label_bytes).trim_end().to_string()
}

fn short_label_str(label_bytes: &[u8], mask: u16) -> String {
    let mut short_label = String::new();

    for (i, &byte) in label_bytes.iter().enumerate() {
        if mask & (1 << (15 - i)) != 0 {
            short_label.push(byte as char);
        }
    }

    short_label.trim().to_string()
}

/// Service component label - names a secondary service component in service
/// lists (e.g. "Two Plus" of the service "Radio Two"). Never signalled for
/// primary components: they are named by the service label.
#[derive(Debug, Serialize)]
pub struct Fig1_4 {
    base: Fig1,
    pub sid: u16,
    /// SCIdS of the component, as signalled in FIG 0/8
    pub scids: u8,
    pub label: String,
    pub short_label: String,
}
impl Fig1_4 {
    // FIG 1/4 - Service component label (SI), clause 8.1.14.3
    pub fn from_bytes(base: Fig1, data: &[u8]) -> Result<Self, FigError> {
        if data.is_empty() {
            return Err(FigError::NoData);
        }

        // identifier field: P/D (1), Rfa (3), SCIdS (4), SId (16 or 32)
        if (data[0] & 0x80) != 0 {
            // data services (32-bit SIds): not modelled (yet)
            return Err(FigError::DataService);
        }

        // identifier field (3), character field (16), character flag field (2)
        if data.len() < 21 {
            return Err(FigError::InvalidSize { l: data.len() });
        }

        let scids = data[0] & 0x0F;
        let sid = u16::from_be_bytes([data[1], data[2]]);
        let label_bytes = &data[3..19];
        let label = label_str(label_bytes);
        let short_label = short_label_str(label_bytes, u16::from_be_bytes([data[19], data[20]]));

        Ok(Self {
            base,
            sid,
            scids,
            label,
            short_label,
        })
    }
}

#[derive(Debug, Serialize)]
pub enum Fig {
    F0_0(Fig0_0),
    F0_1(Fig0_1),
    F0_2(Fig0_2),
    F0_3(Fig0_3),
    F0_5(Fig0_5),
    F0_8(Fig0_8),
    F0_9(Fig0_9),
    F0_10(Fig0_10),
    F0_13(Fig0_13),
    //
    F1_0(Fig1_0),
    F1_1(Fig1_1),
    F1_4(Fig1_4),
}

#[derive(Debug, Error)]
pub enum FigError {
    #[error("Unsupported FIG: {kind}")]
    Unsupported { kind: u8 },

    #[error("Missing FIG data")]
    InvalidSize { l: usize },

    #[error("Missing FIG data")]
    NoData,

    #[error("Data services (32-bit SId) are not supported")]
    DataService,

    #[error("MCI of the next configuration")]
    NextConfiguration,
}

#[derive(Debug, Error)]
pub enum FicError {
    #[error("Invalid FIC size: {l}")]
    SizeInvalid { l: usize },

    #[error("FIG error: {0}")]
    FigError(#[from] FigError), // converts FigError to FicError
}

#[derive(Debug)]
pub struct FicDecoder {
    #[allow(dead_code)]
    eid: Option<String>,
}

/// FIGs of all valid FIBs of one FIC, plus the number of FIBs discarded.
#[derive(Debug, Default)]
pub struct FicDecodeResult {
    pub figs: Vec<Fig>,
    pub fib_count: usize,
    /// FIBs discarded due to a CRC mismatch
    pub fib_crc_errors: usize,
}

impl FicDecoder {
    pub fn from_bytes(data: &[u8]) -> Result<FicDecodeResult, FicError> {
        if (data.len() % 32) != 0 {
            return Err(FicError::SizeInvalid { l: data.len() });
        }

        let mut result = FicDecodeResult::default();

        // each FIB is checked & decoded on its own: a corrupt one does not
        // take the others of the same FIC down with it.
        for chunk in data.chunks(32) {
            result.fib_count += 1;

            let crc_stored = u16::from_be_bytes([chunk[30], chunk[31]]);
            let crc_calculated = utils::calc_crc16_ccitt(&chunk[..30]);
            if crc_stored != crc_calculated {
                log::debug!("FicDecoder: discarding FIB due to CRC mismatch");
                result.fib_crc_errors += 1;
                continue;
            }

            match Self::decode_fib(chunk) {
                Ok(figs) => result.figs.extend(figs),
                Err(e) => log::warn!("FicDecoder: error decoding FIB: {e}"),
            }
        }

        Ok(result)
    }

    /// Decode the FIGs of one FIB - the CRC has to be checked before.
    fn decode_fib(data: &[u8]) -> Result<Vec<Fig>, FicError> {
        let mut figs: Vec<Fig> = Vec::new();

        let mut offset = 0;

        while offset < 30 && data[offset] != 0xFF {
            let fig_type = data[offset] >> 5;
            let fig_length = (data[offset] & 0x1F) as usize;

            offset += 1;

            // primary type: 0 / 1
            match fig_type {
                0 => {
                    match Self::decode_fig0(&data[offset..offset + fig_length]) {
                        Ok(fig) => figs.push(fig),
                        Err(_e) => {}
                    };
                }
                1 => {
                    match Self::decode_fig1(&data[offset..offset + fig_length]) {
                        Ok(fig) => figs.push(fig),
                        Err(_e) => {}
                    };
                }
                _ => {
                    log::warn!("Unknown FIG type: {}", fig_type);
                }
            }

            offset += fig_length;
        }

        // log::debug!("FicDecoder: {} figs", figs.len());

        Ok(figs)
    }

    fn decode_fig0(data: &[u8]) -> Result<Fig, FigError> {
        if data.is_empty() {
            return Err(FigError::NoData);
        }

        let header = data[0];

        let cn = header & 0x80 != 0; // Bit 7
        let oe = header & 0x40 != 0; // Bit 6
        let pd = header & 0x20 != 0; // Bit 5
        let ext = header & 0x1F; // Bits 0-4

        // log::debug!("FIG0: cn: {}, oe: {}, pd: {}, ext: {}", cn, oe, pd, ext);

        let base = Fig0 { cn, oe, pd, ext };

        // in the MCI extensions the C/N flag marks the configuration that
        // follows a multiplex reconfiguration (clause 6.2): applying it early
        // would e.g. drop a component that is still on air.
        if cn && matches!(ext, 1 | 2 | 3 | 8 | 13) {
            return Err(FigError::NextConfiguration);
        }

        match ext {
            0 => Ok(Fig::F0_0(Fig0_0::from_bytes(base, &data[1..])?)),
            1 => Ok(Fig::F0_1(Fig0_1::from_bytes(base, &data[1..])?)),
            2 => Ok(Fig::F0_2(Fig0_2::from_bytes(base, &data[1..])?)),
            3 => Ok(Fig::F0_3(Fig0_3::from_bytes(base, &data[1..])?)),
            5 => Ok(Fig::F0_5(Fig0_5::from_bytes(base, &data[1..])?)),
            8 => Ok(Fig::F0_8(Fig0_8::from_bytes(base, &data[1..])?)),
            9 => Ok(Fig::F0_9(Fig0_9::from_bytes(base, &data[1..])?)),
            10 => Ok(Fig::F0_10(Fig0_10::from_bytes(base, &data[1..])?)),
            13 => Ok(Fig::F0_13(Fig0_13::from_bytes(base, &data[1..])?)),
            _ => Err(FigError::Unsupported { kind: ext }),
        }
    }

    fn decode_fig1(data: &[u8]) -> Result<Fig, FigError> {
        if data.is_empty() {
            return Err(FigError::NoData);
        }

        let header = data[0];

        let charset = header >> 4; // Upper 4 bits
        let oe = (header & 0x08) != 0; // Bit 3 (boolean)
        let ext = header & 0x07; // Lower 3 bits

        // log::debug!("FIG1: charset: {}, oe: {}, ext: {}", charset, oe, ext);

        let base = Fig1 { charset, oe, ext };

        match ext {
            0 => Ok(Fig::F1_0(Fig1_0::from_bytes(base, &data[1..])?)),
            1 => Ok(Fig::F1_1(Fig1_1::from_bytes(base, &data[1..])?)),
            4 => Ok(Fig::F1_4(Fig1_4::from_bytes(base, &data[1..])?)),
            _ => Err(FigError::Unsupported { kind: ext }),
        }
    }
}

const UEP_SIZES: [usize; 64] = [
    16, 21, 24, 29, 35, 24, 29, 35, 42, 52, 29, 35, 42, 52, 32, 42, 48, 58, 70, 40, 52, 58, 70, 84,
    48, 58, 70, 84, 104, 58, 70, 84, 104, 64, 84, 96, 116, 140, 80, 104, 116, 140, 168, 96, 116,
    140, 168, 208, 116, 140, 168, 208, 232, 128, 168, 192, 232, 280, 160, 208, 280, 192, 280, 416,
];

const UEP_PLS: [u8; 64] = [
    5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3,
    2, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 3, 2, 1, 5, 4, 2, 5, 3, 1,
];

const UEP_BITRATES: [usize; 64] = [
    32, 32, 32, 32, 32, 48, 48, 48, 48, 48, 56, 56, 56, 56, 64, 64, 64, 64, 64, 80, 80, 80, 80, 80,
    96, 96, 96, 96, 96, 112, 112, 112, 112, 128, 128, 128, 128, 128, 160, 160, 160, 160, 160, 192,
    192, 192, 192, 192, 224, 224, 224, 224, 224, 256, 256, 256, 256, 256, 320, 320, 320, 384, 384,
    384,
];

const EEP_A_SIZE_FACTORS: [usize; 4] = [12, 8, 6, 4];
const EEP_B_SIZE_FACTORS: [usize; 4] = [27, 21, 18, 15];

#[cfg(test)]
mod tests {
    use super::*;

    /// empty FIB (end marker / padding only) with a valid CRC
    fn empty_fib() -> Vec<u8> {
        let mut fib = vec![0xFF; 30];
        let crc = utils::calc_crc16_ccitt(&fib);
        fib.extend_from_slice(&crc.to_be_bytes());
        fib
    }

    fn fig0(ext: u8, pd: bool) -> Fig0 {
        Fig0 {
            cn: false,
            oe: false,
            pd,
            ext,
        }
    }

    #[test]
    fn fig0_2_primary_and_secondary_components() {
        let data = [
            0xC2, 0x21, // SId 0xC221
            0x02, // Rfa 0, CAId 0, 2 components
            0x00, 0x06 << 2 | 0x02, // TMId 0, ASCTy 0 (DAB), SubChId 6, primary
            0x3F, 0x07 << 2, // TMId 0, ASCTy 63 (DAB+), SubChId 7, secondary
        ];
        let fig = Fig0_2::from_bytes(fig0(2, false), &data).unwrap();
        assert_eq!(fig.services.len(), 1);
        let svc = &fig.services[0];
        assert_eq!(svc.sid, 0xC221);
        assert_eq!(svc.components.len(), 2);
        assert_eq!(svc.components[0].subchid, Some(6));
        assert!(svc.components[0].primary);
        assert_eq!(svc.components[0].ascty, 0);
        assert_eq!(svc.components[1].subchid, Some(7));
        assert!(!svc.components[1].primary);
        assert_eq!(svc.components[1].ascty, 63);
    }

    #[test]
    fn fig0_2_packet_mode_and_ca_components() {
        let data = [
            0xC2, 0x21, 0x03, // SId 0xC221, 3 components
            0x00, 0x05 << 2 | 0x02, // stream audio, SubChId 5, primary
            0xD5, 0x9C, // TMId 3, SCId 0x567 (0x15 << 6 | 0x27), secondary
            0x00, 0x09 << 2 | 0x01, // stream audio, SubChId 9, CA
        ];
        let fig = Fig0_2::from_bytes(fig0(2, false), &data).unwrap();
        let comps = &fig.services[0].components;
        assert_eq!(comps.len(), 2, "CA component is ignored");
        assert_eq!(comps[1].tmid, 3);
        assert_eq!(comps[1].subchid, None);
        assert_eq!(comps[1].scid, Some(0x567));
    }

    #[test]
    fn fig0_2_data_services_are_skipped() {
        // 32-bit SId: would be misread as two services with 16-bit SIds
        let data = [0xE0, 0x12, 0x34, 0x56, 0x01, 0xC0, 0x04];
        let fig = Fig0_2::from_bytes(fig0(2, true), &data).unwrap();
        assert!(fig.services.is_empty());
    }

    #[test]
    fn fig0_8_short_and_long_form() {
        let data = [
            0xC2, 0x21, 0x01, 0x07, // SId, SCIdS 1, short form SubChId 7
            0xC2, 0x21, 0x82, 0x85, 0x67, 0x00, // SCIdS 2 + Ext, long form SCId 0x567, Rfa
            0xC2, 0x22, 0x00, 0x05, // SCIdS 0 (primary), SubChId 5
        ];
        let fig = Fig0_8::from_bytes(fig0(8, false), &data).unwrap();
        assert_eq!(fig.components.len(), 3);

        let c = &fig.components[0];
        assert_eq!((c.sid, c.scids, c.subchid, c.scid), (0xC221, 1, Some(7), None));
        let c = &fig.components[1];
        assert_eq!((c.sid, c.scids, c.subchid, c.scid), (0xC221, 2, None, Some(0x567)));
        let c = &fig.components[2];
        assert_eq!((c.sid, c.scids, c.subchid, c.scid), (0xC222, 0, Some(5), None));
    }

    #[test]
    fn fig0_8_truncated() {
        let data = [0xC2, 0x21, 0x81, 0x07]; // Ext flag set, Rfa byte missing
        assert!(Fig0_8::from_bytes(fig0(8, false), &data).is_err());
    }

    #[test]
    fn fig0_13_scids_is_a_value() {
        let data = [
            0xC2, 0x21, 0x31, // SId, SCIdS 3, 1 user application
            0x00, 0x40, // UA type 2 (SlideShow), data length 0
        ];
        let fig = Fig0_13::from_bytes(fig0(13, false), &data).unwrap();
        assert_eq!(fig.services[0].scids, 3);
        assert_eq!(fig.services[0].uas.len(), 1);
    }

    #[test]
    fn fig1_4_service_component_label() {
        let mut data = vec![0x01, 0xC2, 0x21]; // P/D 0, SCIdS 1, SId 0xC221
        data.extend_from_slice(b"Radio Two Plus  ");
        data.extend_from_slice(&[0x00, 0x00]);
        // short label "Two Plus": characters 6..13
        let mask: u16 = 0b0000_0011_1111_1100;
        data[19..21].copy_from_slice(&mask.to_be_bytes());

        let base = Fig1 {
            charset: 0,
            oe: false,
            ext: 4,
        };
        let fig = Fig1_4::from_bytes(base, &data).unwrap();
        assert_eq!(fig.sid, 0xC221);
        assert_eq!(fig.scids, 1);
        assert_eq!(fig.label, "Radio Two Plus");
        assert_eq!(fig.short_label, "Two Plus");
    }

    #[test]
    fn fig1_4_data_service_is_not_supported() {
        let data = [0x81, 0xE0, 0x12, 0x34, 0x56];
        let base = Fig1 {
            charset: 0,
            oe: false,
            ext: 4,
        };
        assert!(matches!(
            Fig1_4::from_bytes(base, &data),
            Err(FigError::DataService)
        ));
    }

    #[test]
    fn next_configuration_mci_is_ignored() {
        // FIG 0/2 header with C/N set
        let data = [0x82, 0xC2, 0x21, 0x01, 0x00, 0x06 << 2 | 0x02];
        assert!(matches!(
            FicDecoder::decode_fig0(&data),
            Err(FigError::NextConfiguration)
        ));
        let data = [0x02, 0xC2, 0x21, 0x01, 0x00, 0x06 << 2 | 0x02];
        assert!(matches!(FicDecoder::decode_fig0(&data), Ok(Fig::F0_2(_))));
    }

    #[test]
    fn fib_crc_errors_are_counted_and_discarded() {
        let mut fic = Vec::new();
        for _ in 0..3 {
            fic.extend(empty_fib());
        }
        let r = FicDecoder::from_bytes(&fic).unwrap();
        assert_eq!(r.fib_count, 3);
        assert_eq!(r.fib_crc_errors, 0);

        fic[32 + 5] ^= 0x10; // corrupt the second FIB
        let r = FicDecoder::from_bytes(&fic).unwrap();
        assert_eq!(r.fib_count, 3);
        assert_eq!(r.fib_crc_errors, 1);
    }
}
