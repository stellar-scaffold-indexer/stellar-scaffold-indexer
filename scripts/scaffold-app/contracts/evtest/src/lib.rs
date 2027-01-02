#![no_std]
use soroban_sdk::{contract, contractevent, contractimpl, Address, Env};

#[contractevent]
pub struct Pinged {
    #[topic]
    pub from: Address,
    pub n: u32,
}

#[contract]
pub struct Evtest;

#[contractimpl]
impl Evtest {
    pub fn ping(env: Env, from: Address, n: u32) {
        from.require_auth();
        Pinged { from, n }.publish(&env);
    }
}
