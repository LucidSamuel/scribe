// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

import {SimpleVault} from "../src/SimpleVault.sol";

/// @notice Minimal actor proxy so tests run completely offline without forge-std.
contract VaultActor {
    function deposit(SimpleVault vault, uint256 assets) external returns (uint256) {
        return vault.deposit(assets);
    }

    function redeem(SimpleVault vault, uint256 shares) external returns (uint256) {
        return vault.redeem(shares);
    }

    function donate(SimpleVault vault, uint256 assets) external {
        vault.donate(assets);
    }
}

/// @title SimpleVaultTest
/// @notice Zero-dependency Foundry test suite for SimpleVault.
/// Deliberately exercises clean exact ratios so Scribe's mutation calibration
/// surfaces the subtle ceiling-rounding escape in `convertToAssets`.
contract SimpleVaultTest {
    function test_depositAndRedeemConservation() public {
        SimpleVault vault = new SimpleVault();
        VaultActor alice = new VaultActor();

        vault.fund(address(alice), 1000);
        uint256 minted = alice.deposit(vault, 600);
        require(minted == 600, "unexpected initial shares");
        require(vault.isSolvent(), "vault insolvent after deposit");

        uint256 out = alice.redeem(vault, 300);
        require(out == 300, "unexpected redeem assets");
        require(vault.totalShares() == 300, "totalShares mismatch");
        require(vault.shareBalance(address(alice)) == 300, "alice shares mismatch");
        require(vault.totalAssets() == 300, "vault assets mismatch");
        require(vault.assetBalance(address(alice)) == 700, "alice assets mismatch");
        require(
            vault.totalAssets() + vault.assetBalance(address(alice)) == 1000,
            "asset conservation violated"
        );
        require(vault.isSolvent(), "vault insolvent after redeem");
    }

    function test_donationExchangeRateExactRatio() public {
        SimpleVault vault = new SimpleVault();
        VaultActor alice = new VaultActor();
        VaultActor bob = new VaultActor();

        vault.fund(address(alice), 150);
        vault.fund(address(bob), 150);

        alice.deposit(vault, 100);
        alice.donate(vault, 50); // vault now has 150 assets for 100 shares (3:2 ratio)

        uint256 bobShares = bob.deposit(vault, 150); // exact: 150 * 100 / 150 = 100 shares
        require(bobShares == 100, "bob share conversion mismatch");

        uint256 aliceOut = alice.redeem(vault, 50); // exact: 50 * 300 / 200 = 75 assets
        require(aliceOut == 75, "alice redeem conversion mismatch");

        require(
            vault.shareBalance(address(alice)) + vault.shareBalance(address(bob)) == vault.totalShares(),
            "share accounting broken"
        );
        require(
            vault.totalAssets() + vault.assetBalance(address(alice)) + vault.assetBalance(address(bob)) == 300,
            "system conservation broken"
        );
        require(vault.isSolvent(), "vault insolvent");
    }

    function test_unauthorizedRedeemReverts() public {
        SimpleVault vault = new SimpleVault();
        VaultActor alice = new VaultActor();
        VaultActor bob = new VaultActor();

        vault.fund(address(alice), 100);
        alice.deposit(vault, 100);

        (bool ok,) = address(bob).call(
            abi.encodeWithSelector(VaultActor.redeem.selector, vault, uint256(1))
        );
        require(!ok, "bob redeemed without shares");
    }

    function test_zeroDepositReverts() public {
        SimpleVault vault = new SimpleVault();
        VaultActor alice = new VaultActor();

        vault.fund(address(alice), 100);
        (bool ok,) = address(alice).call(
            abi.encodeWithSelector(VaultActor.deposit.selector, vault, uint256(0))
        );
        require(!ok, "zero deposit should revert");
    }
}
