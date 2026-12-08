use serde::Serialize;
use std::fmt;

use super::bus::{emit_event, DabEvent};
use super::fic::Fig;
use super::frame::DetiTag;
use super::msc::{AudioCodec, AudioFormat};
use super::tables;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Subchannel {
    pub id: u8,
    pub start: Option<usize>,
    pub size: Option<usize>,
    pub pl: Option<String>,
    pub bitrate: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceComponent {
    pub scid: u8,
    pub language: Option<tables::Language>,
    pub subchannel_id: Option<u8>,
    pub user_apps: Vec<tables::UserApplication>,
    /// audio coding as signalled in FIG 0/2 (ASCTy) - `None` for non-audio components
    pub audio_codec: Option<AudioCodec>,
    // is this a good idea?
    pub audio_format: Option<AudioFormat>,
    /// primary or secondary service component (P/S flag of FIG 0/2)
    pub primary: bool,
    /// SCIdS (FIG 0/8): identifies the component within its service - 0 for
    /// the primary component. `None` until signalled.
    pub scids: Option<u8>,
    /// service component label (FIG 1/4) - secondary components only
    pub label: Option<String>,
    pub short_label: Option<String>,
}

impl ServiceComponent {
    fn new(subchannel_id: u8, primary: bool, audio_codec: Option<AudioCodec>) -> Self {
        ServiceComponent {
            scid: subchannel_id,
            language: None,
            subchannel_id: Some(subchannel_id),
            user_apps: Vec::new(),
            audio_codec,
            audio_format: None,
            primary,
            scids: None,
            label: None,
            short_label: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Service {
    pub sid: u16,
    pub label: Option<String>,
    pub short_label: Option<String>,
    pub components: Vec<ServiceComponent>,
}

impl Service {
    /// The primary service component - the first one if none is flagged primary.
    pub fn primary_component(&self) -> Option<&ServiceComponent> {
        self.components
            .iter()
            .find(|c| c.primary)
            .or_else(|| self.components.first())
    }

    fn component_by_scids(&mut self, scids: u8) -> Option<&mut ServiceComponent> {
        if scids == 0 {
            // the primary component always uses SCIdS 0 - FIG 0/8 may not be
            // signalled for it at all
            self.components.iter_mut().find(|c| c.primary)
        } else {
            self.components
                .iter_mut()
                .find(|c| c.scids == Some(scids))
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Ensemble {
    pub eid: Option<u16>,
    pub al_flag: Option<bool>,
    pub label: Option<String>,
    pub short_label: Option<String>,
    pub services: Vec<Service>,
    pub subchannels: Vec<Subchannel>,
    pub complete: bool,
}

impl Default for Ensemble {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Ensemble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "0x{:4X}  {:16}  {:3} services",
            self.eid.unwrap_or(0),
            self.label.as_ref().unwrap_or(&"".into()),
            self.services.len()
        )
    }
}

impl Ensemble {
    pub fn new() -> Self {
        Ensemble {
            eid: None,
            al_flag: None,
            label: None,
            short_label: None,
            services: Vec::new(),
            subchannels: Vec::new(),
            complete: false,
        }
    }

    pub async fn feed(&mut self, tag: &DetiTag) -> bool {
        let mut updated = false;

        for fig in &tag.figs {
            match fig {
                Fig::F0_0(fig) => {
                    updated |= self.eid.replace(fig.eid) != Some(fig.eid);
                    updated |= self.al_flag.replace(fig.al_flag) != Some(fig.al_flag);
                }
                Fig::F0_1(fig) => {
                    for sc in &fig.subchannels {
                        let existing_sc = self.subchannels.iter_mut().find(|s| s.id == sc.id);

                        match existing_sc {
                            Some(existing_sc) => {
                                updated |= existing_sc.start.replace(sc.start) != Some(sc.start);
                                updated |= existing_sc.size.replace(sc.size.unwrap_or_default())
                                    != sc.size;
                                updated |=
                                    existing_sc.bitrate.replace(sc.bitrate.unwrap_or_default())
                                        != sc.bitrate;
                                if existing_sc.pl != sc.pl {
                                    existing_sc.pl = sc.pl.clone();
                                    updated = true;
                                }
                            }
                            None => {
                                self.subchannels.push(Subchannel {
                                    id: sc.id,
                                    start: Some(sc.start),
                                    size: sc.size,
                                    pl: sc.pl.clone(),
                                    bitrate: sc.bitrate,
                                });
                                updated = true;
                            }
                        }
                    }
                }
                Fig::F0_2(fig) => {
                    for entry in &fig.services {
                        let idx = match self.services.iter().position(|s| s.sid == entry.sid) {
                            Some(idx) => idx,
                            None => {
                                self.services.push(Service {
                                    sid: entry.sid,
                                    label: None,
                                    short_label: None,
                                    components: Vec::new(),
                                });
                                updated = true;
                                self.services.len() - 1
                            }
                        };
                        let service = &mut self.services[idx];

                        // stream mode components only: packet mode (TMId 3) is not decoded
                        let signalled: Vec<_> = entry
                            .components
                            .iter()
                            .filter_map(|c| c.subchid.map(|subchid| (subchid, c)))
                            .collect();

                        // FIG 0/2 lists all components of a service: drop the ones no
                        // longer signalled, e.g. a temporary secondary service that ended
                        let before = service.components.len();
                        service.components.retain(|c| {
                            signalled
                                .iter()
                                .any(|(subchid, _)| c.subchannel_id == Some(*subchid))
                        });
                        updated |= service.components.len() != before;

                        for (subchid, comp) in signalled {
                            // ASCTy is only defined for stream mode audio (TMId 0)
                            let audio_codec = if comp.tmid == 0 {
                                AudioCodec::from_ascty(comp.ascty)
                            } else {
                                None
                            };

                            match service
                                .components
                                .iter_mut()
                                .find(|c| c.subchannel_id == Some(subchid))
                            {
                                Some(component) => {
                                    // e.g. a reconfiguration from DAB to DAB+
                                    if component.audio_codec != audio_codec {
                                        component.audio_codec = audio_codec;
                                        updated = true;
                                    }
                                    if component.primary != comp.primary {
                                        component.primary = comp.primary;
                                        updated = true;
                                    }
                                }
                                None => {
                                    service.components.push(ServiceComponent::new(
                                        subchid,
                                        comp.primary,
                                        audio_codec,
                                    ));
                                    updated = true;
                                }
                            }
                        }
                    }
                }
                Fig::F0_8(fig) => {
                    for def in &fig.components {
                        // long form (packet mode) components are not modelled
                        let Some(subchid) = def.subchid else {
                            continue;
                        };

                        let component = self
                            .services
                            .iter_mut()
                            .find(|s| s.sid == def.sid)
                            .and_then(|s| {
                                s.components
                                    .iter_mut()
                                    .find(|c| c.subchannel_id == Some(subchid))
                            });

                        if let Some(component) = component {
                            updated |= component.scids.replace(def.scids) != Some(def.scids);
                        }
                    }
                }
                Fig::F0_5(fig) => {
                    for lang in &fig.services {
                        for service in &mut self.services {
                            if let Some(component) =
                                service.components.iter_mut().find(|c| c.scid == lang.scid)
                            {
                                updated |= component.language.replace(lang.language)
                                    != Some(lang.language);
                            }
                        }
                    }
                }
                Fig::F0_13(fig) => {
                    for entry in &fig.services {
                        // SId + SCIdS identify one component (SCIdS 0: the primary one)
                        let component = self
                            .services
                            .iter_mut()
                            .find(|s| s.sid == entry.sid)
                            .and_then(|s| s.component_by_scids(entry.scids));

                        if let Some(component) = component {
                            if component.user_apps != entry.uas {
                                component.user_apps = entry.uas.clone();
                                updated = true;
                            }
                        }
                    }
                }
                Fig::F1_4(fig) => {
                    let component = self
                        .services
                        .iter_mut()
                        .find(|s| s.sid == fig.sid)
                        .and_then(|s| s.component_by_scids(fig.scids))
                        .filter(|c| !c.primary);

                    if let Some(component) = component {
                        updated |=
                            component.label.replace(fig.label.clone()) != Some(fig.label.clone());
                        updated |= component.short_label.replace(fig.short_label.clone())
                            != Some(fig.short_label.clone());
                    }
                }
                Fig::F1_0(fig) => {
                    updated |= self.label.replace(fig.label.clone()) != Some(fig.label.clone());
                    updated |= self.short_label.replace(fig.short_label.clone())
                        != Some(fig.short_label.clone());
                }
                Fig::F1_1(fig) => {
                    if let Some(service) = self.services.iter_mut().find(|s| s.sid == fig.sid) {
                        updated |=
                            service.label.replace(fig.label.clone()) != Some(fig.label.clone());
                        updated |= service.short_label.replace(fig.short_label.clone())
                            != Some(fig.short_label.clone());
                    }
                }
                _ => {}
            }
        }

        if updated {
            // "completeness" means for the moment:
            // - EID and label present
            // - SID and label present on all services

            // this is not so nice, as complete could / will set to true
            // when subchannels are not yet completed (e.g. language)

            self.complete = self.eid.is_some()
                && self.label.is_some()
                && self.services.iter().all(|s| s.label.is_some());
        }

        if updated {
            emit_event(DabEvent::EnsembleUpdated(self.clone()));
        }

        updated
    }

    /// Audio coding of a subchannel, as signalled in FIG 0/2.
    /// `None` if not (yet) known or not a stream mode audio subchannel.
    pub fn audio_codec(&self, subchannel_id: u8) -> Option<AudioCodec> {
        self.services
            .iter()
            .flat_map(|s| s.components.iter())
            .filter(|c| c.subchannel_id == Some(subchannel_id))
            .find_map(|c| c.audio_codec)
    }

    pub fn update_audio_format(&mut self, scid: u8, audio_format: Option<AudioFormat>) -> bool {
        let mut updated = false;

        // println!("Updating audio format for SCID {}: {:?}", scid, audio_format);

        for service in &mut self.services {
            if let Some(component) = service.components.iter_mut().find(|c| c.scid == scid) {
                if component.audio_format != audio_format {
                    component.audio_format = audio_format.clone();
                    updated = true;
                }
            }
        }

        if updated {
            emit_event(DabEvent::EnsembleUpdated(self.clone()));
        }

        updated
    }

    pub fn reset(&mut self) {
        self.eid = None;
        self.al_flag = None;
        self.label = None;
        self.short_label = None;
        self.services.clear();
        self.subchannels.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dab::fic::FicDecoder;
    use crate::utils;
    use futures::executor::block_on;

    const SID: u16 = 0xC221;

    /// one FIB carrying a single FIG (`fig_type`, FIG data field incl. its header byte)
    fn fib(fig_type: u8, body: &[u8]) -> Vec<u8> {
        let mut fib = vec![fig_type << 5 | body.len() as u8];
        fib.extend_from_slice(body);
        fib.resize(30, 0xFF);
        let crc = utils::calc_crc16_ccitt(&fib);
        fib.extend_from_slice(&crc.to_be_bytes());
        fib
    }

    fn feed(ensemble: &mut Ensemble, fibs: &[Vec<u8>]) {
        let r = FicDecoder::from_bytes(&fibs.concat()).unwrap();
        let tag = DetiTag {
            atstf: Vec::new(),
            figs: r.figs,
            rfudf: Vec::new(),
            fib_count: r.fib_count,
            fib_crc_errors: r.fib_crc_errors,
        };
        block_on(ensemble.feed(&tag));
    }

    /// FIG 0/2: SID with a DAB+ primary component on SubCh 6 and optionally a
    /// DAB+ secondary on SubCh 7
    fn fig0_2(with_secondary: bool) -> Vec<u8> {
        let mut body = vec![0x02, 0xC2, 0x21, if with_secondary { 2 } else { 1 }];
        body.extend_from_slice(&[0x3F, 6 << 2 | 0x02]);
        if with_secondary {
            body.extend_from_slice(&[0x3F, 7 << 2]);
        }
        fib(0, &body)
    }

    fn fig1_4() -> Vec<u8> {
        let mut body = vec![0x04, 0x01, 0xC2, 0x21]; // charset 0, ext 4 / SCIdS 1
        body.extend_from_slice(b"Two Plus        ");
        body.extend_from_slice(&0xFF00u16.to_be_bytes());
        fib(1, &body)
    }

    fn secondary_service() -> Ensemble {
        let mut ensemble = Ensemble::new();
        feed(
            &mut ensemble,
            &[
                fig0_2(true),
                fib(0, &[0x08, 0xC2, 0x21, 0x01, 0x07]), // FIG 0/8: SCIdS 1 -> SubCh 7
                fig1_4(),
                fib(0, &[0x0D, 0xC2, 0x21, 0x11, 0x00, 0x40]), // FIG 0/13: SCIdS 1 -> SLS
            ],
        );
        ensemble
    }

    #[test]
    fn identifies_primary_and_secondary_components() {
        let ensemble = secondary_service();
        let service = &ensemble.services[0];
        assert_eq!(service.sid, SID);
        assert_eq!(service.components.len(), 2);

        let primary = service.primary_component().unwrap();
        assert_eq!(primary.subchannel_id, Some(6));
        assert!(primary.label.is_none());
        assert!(primary.user_apps.is_empty());

        let secondary = service.components.iter().find(|c| !c.primary).unwrap();
        assert_eq!(secondary.subchannel_id, Some(7));
        assert_eq!(secondary.scids, Some(1));
        assert_eq!(secondary.label.as_deref(), Some("Two Plus"));
        assert_eq!(secondary.short_label.as_deref(), Some("Two Plus"));
        assert_eq!(secondary.user_apps, vec![tables::UserApplication::Sls]);
    }

    #[test]
    fn ended_secondary_component_is_removed() {
        let mut ensemble = secondary_service();
        feed(&mut ensemble, &[fig0_2(false)]);

        let service = &ensemble.services[0];
        assert_eq!(service.components.len(), 1);
        assert!(service.components[0].primary);
        assert_eq!(service.components[0].subchannel_id, Some(6));
    }

    #[test]
    fn component_label_needs_scids() {
        // FIG 1/4 before FIG 0/8: the component cannot be identified yet
        let mut ensemble = Ensemble::new();
        feed(&mut ensemble, &[fig0_2(true), fig1_4()]);
        assert!(ensemble.services[0].components.iter().all(|c| c.label.is_none()));
    }
}
